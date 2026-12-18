//! The launcher's data folder (SPEC-A 3, `Portable.cs`).
//!
//! Settings, caches and logs live in a `data` folder beside the executable when that folder can be
//! written ("portable" arrangement). Otherwise they live in the per-user data folder
//! (`$XDG_DATA_HOME` or `~/.local/share` on Linux, `%LOCALAPPDATA%` on Windows) under
//! `WSLauncher`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where the launcher keeps its files, resolved once.
#[derive(Debug, Clone)]
pub struct Portable {
    exe_dir: PathBuf,
    root: PathBuf,
    portable: bool,
}

impl Portable {
    /// Resolve the data root for an executable living in `exe_dir` (SPEC-A 3 steps 1-2).
    ///
    /// `<exe_dir>/data` is used when it can be created and written (tested by creating and
    /// removing a uniquely named `.writable-<pid>-<n>` file, never by inspecting permissions);
    /// otherwise `fallback_root` is used and [`is_portable`](Self::is_portable) is false. The
    /// fallback folder is created lazily by [`path`](Self::path) or by whoever saves a file there.
    pub fn with_exe_dir(exe_dir: impl Into<PathBuf>, fallback_root: impl Into<PathBuf>) -> Self {
        let fallback_root = fallback_root.into();
        Self::with_exe_dir_lazy(exe_dir, move || fallback_root)
    }

    /// [`with_exe_dir`](Self::with_exe_dir) where the fallback folder is worked out only when it is
    /// needed. The real fallback ([`per_user_data_root`]) can create a private folder as a last
    /// resort, which a launcher that can write beside itself must not do on every start.
    pub fn with_exe_dir_lazy(
        exe_dir: impl Into<PathBuf>,
        fallback_root: impl FnOnce() -> PathBuf,
    ) -> Self {
        // A verbatim spelling (`\\?\UNC\...`) is shown and saved in its plain form (audit config-11).
        let exe_dir = strip_verbatim(exe_dir.into());
        let beside = exe_dir.join("data");
        if is_writable(&beside) {
            Portable {
                exe_dir,
                root: beside,
                portable: true,
            }
        } else {
            Portable {
                exe_dir,
                root: fallback_root(),
                portable: false,
            }
        }
    }

    /// The process-wide instance: the real executable's folder (symlinks resolved) and the real
    /// per-user fallback. Resolved on first use and then fixed for the life of the process.
    pub fn global() -> &'static Portable {
        static GLOBAL: OnceLock<Portable> = OnceLock::new();
        GLOBAL.get_or_init(|| Portable::with_exe_dir_lazy(current_exe_dir(), per_user_data_root))
    }

    /// `Portable.Root`: the folder everything is stored in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `Portable.IsPortable`: true when the data folder sits beside the executable.
    pub fn is_portable(&self) -> bool {
        self.portable
    }

    /// The executable's folder (`AppContext.BaseDirectory`, SPEC-A 2.6).
    pub fn exe_dir(&self) -> &Path {
        &self.exe_dir
    }

    /// `Portable.Path(parts...)` (SPEC-A 3 step 3): `root` joined with `parts`, with the PARENT of
    /// the result created. The last component itself is never created.
    /// `path(&["cache", "mirror-x"])` creates `cache/` and returns `<root>/cache/mirror-x`.
    pub fn path(&self, parts: &[&str]) -> io::Result<PathBuf> {
        let mut p = self.root.clone();
        for part in parts {
            p.push(part);
        }
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(p)
    }
}

/// [`Portable::root`] of the process-wide instance.
pub fn root() -> &'static Path {
    Portable::global().root()
}

/// [`Portable::is_portable`] of the process-wide instance.
pub fn is_portable() -> bool {
    Portable::global().is_portable()
}

/// [`Portable::exe_dir`] of the process-wide instance.
pub fn exe_dir() -> &'static Path {
    Portable::global().exe_dir()
}

/// [`Portable::path`] of the process-wide instance.
pub fn path(parts: &[&str]) -> io::Result<PathBuf> {
    Portable::global().path(parts)
}

/// The running executable's folder, symlinks resolved (SPEC-A 2.6, "RUST: use `current_exe()`'s
/// directory, symlinks resolved"). If the executable cannot be found at all the current directory
/// is used, which keeps the launcher usable (portable beside where it was started).
pub fn current_exe_dir() -> PathBuf {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| strip_verbatim(std::fs::canonicalize(&p).unwrap_or(p)));
    exe.and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Windows `canonicalize` returns `\\?\C:\...` (or `\\?\UNC\server\share\...` for a network
/// share, such as a mapped drive); the player should see (and the game should get) the plain form,
/// `C:\...` or `\\server\share\...` (audit config-11). A verbatim path of any other kind (a
/// volume GUID, a device) has no plain form and is left as it is.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let text = p.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            return PathBuf::from(rest.to_string());
        }
        // `UNC\server\share...` (the `UNC` is not case-sensitive) becomes `\\server\share...`.
        if let Some(unc) = rest
            .get(..4)
            .filter(|head| head.eq_ignore_ascii_case(r"UNC\"))
            .map(|_| &rest[4..])
        {
            let mut parts = unc.split('\\');
            let has_server_and_share = parts.next().is_some_and(|s| !s.is_empty())
                && parts.next().is_some_and(|s| !s.is_empty());
            if has_server_and_share {
                return PathBuf::from(format!(r"\\{unc}"));
            }
        }
    }
    p
}

/// A name part that no other launcher process, and no earlier attempt of this one, uses at the same
/// time: `<process id>-<counter>`. Temporary and probe files get it so two launchers sharing one
/// data folder never write the same file (audit config-6, config-8).
pub(crate) fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// `<LocalApplicationData>/WSLauncher`: `$XDG_DATA_HOME` (when absolute) or
/// `~/.local/share` on Linux, `%LOCALAPPDATA%` on Windows (SPEC-A 3 step 2).
pub fn per_user_data_root() -> PathBuf {
    local_app_data().join("WSLauncher")
}

/// The base folder for the per-user data root. `$XDG_DATA_HOME` (absolute) wins, then
/// `$HOME/.local/share`, then the account's home folder from the password database (so a launcher
/// started with no `HOME` still finds the player's own folder). Only when none of that exists is a
/// private, unpredictable folder used, never a fixed name in the shared temp folder.
#[cfg(not(windows))]
fn local_app_data() -> PathBuf {
    let xdg = std::env::var_os("XDG_DATA_HOME");
    let home = std::env::var_os("HOME");
    match data_home_from(xdg, home, passwd_home) {
        Some(p) => p,
        None => private_fallback_root(),
    }
}

/// The choice of [`local_app_data`] with the environment passed in; `passwd_home` is asked only when
/// `$XDG_DATA_HOME` and `$HOME` give nothing.
#[cfg(not(windows))]
fn data_home_from(
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    passwd_home: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(x) = xdg {
        let x = PathBuf::from(x);
        if x.is_absolute() {
            return Some(x);
        }
    }
    let home = home
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(passwd_home)?;
    Some(home.join(".local").join("share"))
}

/// The account's home folder from the password database (`getpwuid_r`, never `getpwuid`, which is
/// not thread-safe). `None` when there is no entry or its folder is blank or not absolute.
#[cfg(unix)]
fn passwd_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: `pwd` and `buf` outlive the call; `getpwuid_r` writes only into them and sets `found`
    // to the entry or null. The strings it points at live in `buf`, which is read before `buf` drops.
    unsafe {
        let mut size = match libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) {
            n if n > 0 => n as usize,
            _ => 1024,
        };
        loop {
            let mut buf = vec![0 as libc::c_char; size];
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut found: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            );
            if rc == libc::ERANGE && size < 1 << 20 {
                size *= 4;
                continue;
            }
            if rc != 0 || found.is_null() || pwd.pw_dir.is_null() {
                return None;
            }
            let dir = std::ffi::CStr::from_ptr(pwd.pw_dir).to_bytes();
            let path = PathBuf::from(std::ffi::OsStr::from_bytes(dir));
            return (!dir.is_empty() && path.is_absolute()).then_some(path);
        }
    }
}

#[cfg(all(not(windows), not(unix)))]
fn passwd_home() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn local_app_data() -> PathBuf {
    if let Some(x) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(x);
    }
    match std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        Some(p) => PathBuf::from(p).join("AppData").join("Local"),
        None => private_fallback_root(),
    }
}

/// The last resort when the account has no home folder at all: a folder in the temp directory with
/// an unpredictable name (so another local user cannot create it first and plant files in it),
/// created private (mode 0700 on Unix) and fixed for the life of the process. Settings saved there
/// are lost when the temp folder is cleared; that is the price of never trusting a shared name.
fn private_fallback_root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::env::temp_dir();
        let mut last = base.join("WSLauncher-private");
        for _ in 0..16 {
            let candidate = base.join(format!("WSLauncher-{:016x}", random_u64()));
            last = candidate.clone();
            if create_private_dir(&candidate).is_ok() {
                return candidate;
            }
        }
        // Creation failed every time (read-only temp folder, say): the name is still unpredictable,
        // and the first save reports the real error.
        last
    })
    .clone()
}

/// A new, empty folder that only this user can enter; fails when the name is taken.
fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

/// 64 random bits: the system's random source where there is one, else the clock and process id.
fn random_u64() -> u64 {
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut b = [0u8; 8];
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut b))
            .is_ok()
        {
            return u64::from_le_bytes(b);
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    nanos.rotate_left(17) ^ (u64::from(std::process::id()) << 32) ^ nanos
}

/// `IsWritable` (SPEC-A 3 step 1): create the folder, write an empty probe file, delete it; any
/// failure means "not writable". The probe name is unique per process and attempt, so a second
/// launcher probing the same folder at the same time can neither fail on nor delete this one's file
/// (audit config-8), and a failed probe never leaves its file behind.
fn is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".writable-{}", unique_suffix()));
    let made = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    // Removal is the last step of the check and is always tried once the file exists.
    made && std::fs::remove_file(&probe).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_exe_dir_is_portable() {
        let exe = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let p = Portable::with_exe_dir(exe.path(), fallback.path());
        assert!(p.is_portable());
        assert_eq!(p.root(), exe.path().join("data"));
        assert_eq!(p.exe_dir(), exe.path());
        assert!(exe.path().join("data").is_dir());
        // The probe file is removed again: the folder holds nothing (its name is unique, so the
        // old check for a fixed `.writable` name could never fail).
        assert_eq!(
            std::fs::read_dir(exe.path().join("data")).unwrap().count(),
            0
        );
    }

    #[test]
    fn the_lazy_fallback_is_only_worked_out_when_needed() {
        let exe = tempfile::tempdir().unwrap();
        // Writable beside the program: the fallback is never asked for (so a last-resort
        // private folder is never created on a normal start).
        let p = Portable::with_exe_dir_lazy(exe.path(), || panic!("fallback asked for"));
        assert!(p.is_portable());
        // Not writable (`data` is a FILE): asked for exactly once.
        let blocked = tempfile::tempdir().unwrap();
        std::fs::write(blocked.path().join("data"), b"x").unwrap();
        let asked = std::cell::Cell::new(0);
        let p = Portable::with_exe_dir_lazy(blocked.path(), || {
            asked.set(asked.get() + 1);
            PathBuf::from("fallback-root")
        });
        assert!(!p.is_portable());
        assert_eq!(p.root(), Path::new("fallback-root"));
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn unwritable_exe_dir_falls_back() {
        let exe = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        // `data` exists as a FILE, so it can never be created as a folder.
        std::fs::write(exe.path().join("data"), b"x").unwrap();
        let fb = fallback.path().join("WSLauncher");
        let p = Portable::with_exe_dir(exe.path(), &fb);
        assert!(!p.is_portable());
        assert_eq!(p.root(), fb);
        // Created lazily, by `path`.
        assert!(!fb.exists());
        let cfg = p.path(&["config.json"]).unwrap();
        assert_eq!(cfg, fb.join("config.json"));
        assert!(fb.is_dir());
        assert!(!cfg.exists());
    }

    #[cfg(unix)]
    #[test]
    fn read_only_exe_dir_falls_back() {
        use std::os::unix::fs::PermissionsExt;
        let exe = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        std::fs::set_permissions(exe.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let p = Portable::with_exe_dir(exe.path(), fallback.path());
        // Running as root ignores the mode; only assert when the directory really is read-only.
        let really_readonly = std::fs::write(exe.path().join("probe"), b"").is_err();
        std::fs::set_permissions(exe.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        if really_readonly {
            assert!(!p.is_portable());
            assert_eq!(p.root(), fallback.path());
        }
    }

    #[test]
    fn path_creates_parent_only() {
        let exe = tempfile::tempdir().unwrap();
        let p = Portable::with_exe_dir(exe.path(), exe.path().join("unused"));
        let a = p.path(&["cache", "mirror-abc123"]).unwrap();
        assert_eq!(
            a,
            exe.path().join("data").join("cache").join("mirror-abc123")
        );
        assert!(a.parent().unwrap().is_dir());
        assert!(!a.exists(), "the last component must not be created");
        let b = p.path(&["logs", "proton.txt"]).unwrap();
        assert!(b.parent().unwrap().is_dir());
        // A single part has the root itself as parent.
        let c = p.path(&["config.json"]).unwrap();
        assert_eq!(c, p.root().join("config.json"));
        // No parts: the root itself, parent (exe dir) exists.
        assert_eq!(p.path(&[]).unwrap(), p.root());
    }

    #[test]
    fn path_reports_io_errors() {
        let exe = tempfile::tempdir().unwrap();
        let p = Portable::with_exe_dir(exe.path(), exe.path().join("unused"));
        // `cache` exists as a file, so creating `cache/` as the parent of `cache/x` must fail.
        std::fs::write(p.root().join("cache"), b"x").unwrap();
        assert!(p.path(&["cache", "x"]).is_err());
    }

    #[test]
    fn per_user_root_shape() {
        let r = per_user_data_root();
        assert!(r.ends_with(Path::new("WSLauncher")));
    }

    #[test]
    fn probe_leaves_nothing_behind_and_two_probers_do_not_collide() {
        // Several launchers probing one data folder at once must all pass; with the old fixed
        // `.writable` name one of them removed the other's file and failed (audit config-8).
        let exe = tempfile::tempdir().unwrap();
        let data = exe.path().join("data");
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let d = data.clone();
                std::thread::spawn(move || (0..200).all(|_| is_writable(&d)))
            })
            .collect();
        for h in handles {
            assert!(h.join().unwrap(), "a probe failed because of another probe");
        }
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        // A folder that cannot be created fails the probe and leaves nothing either.
        std::fs::write(exe.path().join("file"), b"x").unwrap();
        assert!(!is_writable(&exe.path().join("file").join("data")));
    }

    #[test]
    fn unique_suffixes_differ() {
        let a = unique_suffix();
        let b = unique_suffix();
        assert_ne!(a, b);
        assert!(a.starts_with(&format!("{}-", std::process::id())));
    }

    #[cfg(not(windows))]
    mod data_home {
        use super::super::*;
        use std::ffi::OsString;

        fn os(s: &str) -> Option<OsString> {
            Some(OsString::from(s))
        }

        #[test]
        fn xdg_then_home_then_the_password_database() {
            let never = || -> Option<PathBuf> { panic!("the password database was not needed") };
            assert_eq!(
                data_home_from(os("/x/data"), os("/homes/p"), never),
                Some(PathBuf::from("/x/data"))
            );
            // A relative XDG_DATA_HOME is ignored.
            assert_eq!(
                data_home_from(os("rel"), os("/homes/p"), never),
                Some(PathBuf::from("/homes/p/.local/share"))
            );
            assert_eq!(
                data_home_from(None, os("/homes/p"), never),
                Some(PathBuf::from("/homes/p/.local/share"))
            );
            // No HOME, or an empty one: the account's own home from the password database.
            let pw = || Some(PathBuf::from("/homes/acct"));
            assert_eq!(
                data_home_from(None, None, pw),
                Some(PathBuf::from("/homes/acct/.local/share"))
            );
            assert_eq!(
                data_home_from(None, os(""), pw),
                Some(PathBuf::from("/homes/acct/.local/share"))
            );
            // Nothing at all: no answer, so the caller must not invent a shared name.
            assert_eq!(data_home_from(None, None, || None), None);
        }

        #[cfg(unix)]
        #[test]
        fn the_password_database_gives_an_absolute_home_or_nothing() {
            if let Some(h) = passwd_home() {
                assert!(h.is_absolute() && !h.as_os_str().is_empty(), "{h:?}");
            }
        }

        #[test]
        fn the_last_resort_is_private_unpredictable_and_stable() {
            let a = private_fallback_root();
            assert_eq!(
                a,
                private_fallback_root(),
                "one folder for the whole process"
            );
            let name = a.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("WSLauncher-") && name.len() > "WSLauncher-".len() + 8);
            assert_ne!(a, std::env::temp_dir().join("WSLauncher"));
            assert!(a.is_dir());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&a).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "only the owner may enter: {mode:o}");
            }
            // A taken name is refused rather than shared.
            assert!(create_private_dir(&a).is_err());
            // Leave the shared temp folder as found (no other test uses the process-wide folder).
            std::fs::remove_dir(&a).unwrap();
        }
    }

    #[test]
    fn exe_dir_is_an_existing_absolute_folder() {
        let d = current_exe_dir();
        assert!(d.is_absolute());
        assert!(d.is_dir());
        // Not touching `Portable::global()` here: it would create a `data` folder beside the test binary.
    }
}

#[cfg(test)]
mod verbatim_tests {
    use super::strip_verbatim;
    use std::path::PathBuf;

    #[test]
    fn strips_the_verbatim_drive_prefix_only() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\games\nu")),
            PathBuf::from(r"C:\games\nu")
        );
        // audit config-11: a network share loses its verbatim form too (this test used to pin the
        // verbatim form as the wanted result)
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\unc\srv\share\games\nu")),
            PathBuf::from(r"\\srv\share\games\nu")
        );
        // no server or no share: not a share path, left as it is
        for odd in [
            r"\\?\UNC\",
            r"\\?\UNC\srv",
            r"\\?\UNC\srv\",
            r"\\?\UNC\\share",
            r"\\?\UNCx\srv\share",
            r"\\?\Volume{1234}\games",
            r"\\?\C:",
            r"\\srv\share",
            r"C:\games",
        ] {
            assert_eq!(
                strip_verbatim(PathBuf::from(odd)),
                PathBuf::from(odd),
                "{odd}"
            );
        }
        assert_eq!(
            strip_verbatim(PathBuf::from("/srv/nu")),
            PathBuf::from("/srv/nu")
        );
    }
}
