//! Where Proton keeps its files, and what the drive underneath allows (audit #9, fs-kinds-1/4/6, linux-1).
//! Owner: worker "linux".
//!
//! Proton builds its prefix out of symbolic links, one of them named `c:`. A data folder on FAT or exFAT
//! refuses symlinks, and an NTFS drive mounted through ntfs-3g with `windows_names` refuses the colon, so
//! Proton crashes while building the prefix and the player only sees "Launching..." and then nothing.
//! [`for_data_root`] tests this once with one real symlink and, when the drive refuses, keeps the prefix and
//! the downloaded Protons in the per-user data folder instead. [`Storage::notice`] carries the plain-English
//! reason so the controller can tell the player once.
//!
//! The other drive test here is `noexec`: a Proton on a drive mounted without permission to run programs can
//! never start, so such builds are labelled and never picked automatically, and downloads into one are refused.
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Where the Proton prefix (`<root>/proton`) and the downloaded Protons (`<root>/protons`) live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Storage {
    /// The data folder itself, or the per-user data folder when the data folder cannot hold a prefix.
    pub root: PathBuf,
    /// Why the data folder was not used (plain English, English only). `None` when it is in use.
    pub notice: Option<String>,
}

impl Storage {
    /// The data folder is used as it is.
    pub fn in_place(data_root: &Path) -> Storage {
        Storage {
            root: data_root.to_path_buf(),
            notice: None,
        }
    }
}

/// Tests one folder; `Err(cause)` means "Proton cannot build its prefix here".
pub type SymlinkProbe = fn(&Path) -> Result<(), String>;

/// Create and delete one symbolic link whose name contains `:` in `dir`. A folder that does not exist is
/// not judged (nothing is created for it): Play and the download create it later and report their own errors.
pub fn probe_symlink_colon(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    // pid in the name: two launchers probing the same folder never trip over each other's file
    let link = dir.join(format!(".wslauncher-probe-{}:c", std::process::id()));
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink("z:", &link).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&link);
    Ok(())
}

/// Decide where Proton's files go. `probe` is run on the data folder; when it refuses and `fallback_root`
/// is a different folder, the fallback is used and the reason is recorded.
pub fn choose(data_root: &Path, fallback_root: &Path, probe: SymlinkProbe) -> Storage {
    match probe(data_root) {
        Ok(()) => Storage::in_place(data_root),
        Err(_) if same_place(data_root, fallback_root) => Storage::in_place(data_root),
        Err(cause) => Storage {
            root: fallback_root.to_path_buf(),
            notice: Some(format!(
                "The data folder ({}) is on a drive that does not allow the symbolic links Proton needs \
                 ({cause}), which is typical for FAT, exFAT and some NTFS drives. The Proton prefix and the \
                 downloaded Protons are kept in {} instead.",
                data_root.display(),
                fallback_root.display()
            )),
        },
    }
}

fn same_place(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

type StorageCache = Mutex<HashMap<PathBuf, Storage>>;

/// `for_data_root` with the cache, the fallback folder and the probe chosen (so tests need no real drive).
/// A data folder that does not exist yet is not judged and the answer is not remembered: the probe cannot test
/// it, and remembering "use in place" would keep the prefix on a drive that refuses symlinks for the rest of
/// the run once the folder is created there.
fn for_data_root_with(
    cache: &StorageCache,
    data_root: &Path,
    fallback_root: &Path,
    probe: SymlinkProbe,
) -> Storage {
    if !data_root.is_dir() {
        return Storage::in_place(data_root);
    }
    if let Some(found) = cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(data_root)
    {
        return found.clone();
    }
    let storage = choose(data_root, fallback_root, probe);
    cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(data_root.to_path_buf(), storage.clone());
    storage
}

/// The real answer for `data_root`: the real probe, the real per-user data folder, remembered for the whole
/// run (the state snapshot asks on every refresh, and a mount does not change its flags while we run).
pub fn for_data_root(data_root: &Path) -> Storage {
    static CACHE: OnceLock<StorageCache> = OnceLock::new();
    for_data_root_with(
        CACHE.get_or_init(|| Mutex::new(HashMap::new())),
        data_root,
        &wslauncher_core::portable::per_user_data_root(),
        probe_symlink_colon,
    )
}

/// For the controller: the reason (telling the player once per run is the controller's job) why Proton's
/// files are not in the data folder, or `None` when they are.
#[allow(dead_code)] // the controller shows it (wave 2); tests cover it here
pub fn notice(data_root: &Path) -> Option<String> {
    for_data_root(data_root).notice
}

/// The nearest folder that exists, starting at `path` itself.
fn existing_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.exists())
}

fn statvfs_of(path: &Path) -> Option<libc::statvfs> {
    use std::os::unix::ffi::OsStrExt;
    let at = existing_ancestor(path)?;
    let c = std::ffi::CString::new(at.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid NUL-terminated path and `st` is a zeroed struct statvfs fills in.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(c.as_ptr(), &mut st) == 0).then_some(st)
    }
}

/// True when `path` (or its nearest existing parent) is on a mount with `noexec`. Unknown counts as false.
pub fn is_noexec(path: &Path) -> bool {
    statvfs_of(path).is_some_and(|st| st.f_flag & libc::ST_NOEXEC != 0)
}

/// Bytes a normal user can still write on the drive holding `path` (nearest existing parent). `None` when
/// the drive does not say.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let st = statvfs_of(path)?;
    #[allow(clippy::unnecessary_cast)] // the fields are `c_ulong`: 32 bits on some Linux targets
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn is_root() -> bool {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() == 0 }
    }

    fn refuses(_: &Path) -> Result<(), String> {
        Err("Operation not permitted (os error 1)".to_string())
    }
    fn allows(_: &Path) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn the_probe_creates_and_removes_one_symlink_with_a_colon_in_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        probe_symlink_colon(tmp.path()).unwrap();
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            0,
            "the test link is gone again"
        );
        // a folder that does not exist yet is not judged, and nothing is created for it
        let missing = tmp.path().join("later");
        probe_symlink_colon(&missing).unwrap();
        assert!(!missing.exists());
    }

    #[test]
    fn the_probe_reports_the_real_cause_when_the_folder_refuses() {
        if is_root() {
            return; // root ignores folder modes
        }
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let err = probe_symlink_colon(&locked).unwrap_err();
        assert!(err.contains("Permission denied"), "{err}");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_data_folder_that_refuses_symlinks_moves_proton_to_the_per_user_folder() {
        let data = Path::new("/mnt/exfat/WSLauncher/data");
        let user = Path::new("/srv/player-share/WSLauncher");
        let s = choose(data, user, refuses);
        assert_eq!(s.root, user);
        let text = s.notice.expect("the player is told why");
        assert!(text.contains("/mnt/exfat/WSLauncher/data"), "{text}");
        assert!(text.contains("/srv/player-share/WSLauncher"), "{text}");
        assert!(
            text.contains("Operation not permitted"),
            "the real cause stays: {text}"
        );

        let s = choose(data, user, allows);
        assert_eq!(s, Storage::in_place(data));
        assert!(s.notice.is_none());

        // nowhere better to go: stay, and do not claim a move that did not happen
        let s = choose(data, data, refuses);
        assert_eq!(s, Storage::in_place(data));
    }

    #[test]
    fn a_data_folder_that_does_not_exist_yet_is_not_judged_and_not_remembered() {
        // The folder is made later on a drive that refuses symlinks: the second answer must see it.
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let user = tmp.path().join("per-user");
        let cache = Mutex::new(HashMap::new());
        let s = for_data_root_with(&cache, &data, &user, refuses);
        assert_eq!(s, Storage::in_place(&data));
        assert!(cache.lock().unwrap().is_empty(), "nothing was remembered");
        fs::create_dir(&data).unwrap();
        let s = for_data_root_with(&cache, &data, &user, refuses);
        assert_eq!(s.root, user, "now it is judged, and the drive refuses");
        assert!(s.notice.is_some());
        // an existing folder is remembered: the probe is not asked again
        let s2 = for_data_root_with(&cache, &data, &user, allows);
        assert_eq!(s2, s);
    }

    #[test]
    fn the_real_answer_is_remembered_and_in_place_on_an_ordinary_drive() {
        let tmp = tempfile::tempdir().unwrap();
        let s = for_data_root(tmp.path());
        assert_eq!(s, Storage::in_place(tmp.path()));
        assert_eq!(notice(tmp.path()), None);
        assert_eq!(for_data_root(tmp.path()), s);
    }

    /// The `noexec` flag of the mount that holds `path`, read independently from /proc/self/mountinfo.
    fn mountinfo_noexec(path: &str) -> Option<bool> {
        let text = fs::read_to_string("/proc/self/mountinfo").ok()?;
        let mut best: Option<(usize, bool)> = None;
        for line in text.lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let (mp, opts) = (f.get(4)?, f.get(5)?);
            let inside = path == *mp || path.starts_with(&format!("{}/", mp.trim_end_matches('/')));
            if inside && best.is_none_or(|(len, _)| mp.len() >= len) {
                best = Some((mp.len(), opts.split(',').any(|o| o == "noexec")));
            }
        }
        best.map(|(_, b)| b)
    }

    #[test]
    fn noexec_detection_agrees_with_the_mount_table() {
        for p in ["/", "/proc", "/tmp", "/dev"] {
            if let Some(expected) = mountinfo_noexec(p) {
                assert_eq!(is_noexec(Path::new(p)), expected, "{p}");
            }
        }
        // a folder that does not exist yet is judged by its nearest parent
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            is_noexec(&tmp.path().join("not/yet/there")),
            is_noexec(tmp.path())
        );
    }

    #[test]
    fn free_space_is_reported_for_real_folders() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(free_bytes(tmp.path()).is_some());
        assert!(free_bytes(&tmp.path().join("a/b")).is_some());
    }
}
