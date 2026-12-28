//! The Wine that Play uses on macOS: one pinned Wine build with one pinned DXVK, downloaded on the first Play,
//! checked against the SHA-256 written here, and kept in the launcher's data folder.
//!
//! ```text
//! <data>/wine/<RUNTIME_ID>/   Wine, with DXVK's d3d11.dll and d3d10core.dll in place of its own
//! <data>/wine/prefix/         the Windows folder ("prefix") the game runs in
//! ```
//!
//! DXVK and not DXMT: this Wine build does not export the window functions DXMT needs, and the client exits.
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wslauncher_core::client::free_space;
use wslauncher_core::CancelToken;

/// One file to download. A new version means a new `url`, `size`, `sha256` and [`RUNTIME_ID`].
struct Download {
    name: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

const WINE: Download = Download {
    name: "Wine",
    url: "https://github.com/Gcenx/macOS_Wine_builds/releases/download/11.23/wine-staging-11.23-macos-x64.tar.xz",
    size: 228_346_412,
    sha256: "a0ed1eb91bdb90e255c62c4ad60521ac4b7b88bbb8759775c61d8921ef5eed63",
};

const DXVK: Download = Download {
    name: "DXVK",
    url: "https://github.com/Gcenx/DXVK-macOS/releases/download/v1.10.3-20230507-repack/dxvk-macOS-async-v1.10.3-20230507-repack-builtin.tar.gz",
    size: 2_785_833,
    sha256: "810b1e5caf8ce975b784fae866a130ad23fa0ea233b0e5609cbc4a45f3ef6f00",
};

/// Folder name of the unpacked pair. A launcher with another pair makes its own folder.
const RUNTIME_ID: &str = "wine-staging-11.23-dxvk-1.10.3";
const WINE_IN_ARCHIVE: &str = "Wine Staging.app/Contents/Resources/wine";
const DXVK_IN_ARCHIVE: &str = "dxvk-macOS-async-v1.10.3-20230507-repack-builtin/x86_64-windows";

/// Written into the prefix when it is complete; holds the [`RUNTIME_ID`] that made it.
const PREFIX_MARKER: &str = ".wslauncher-ready";
const WORK_PREFIX: &str = ".download-";
/// The archives, the unpacked Wine (about 900 MB) and the prefix (about 400 MB), with some room.
const NEEDED_BYTES: u64 = 2_000_000_000;
const PREFIX_TIMEOUT: Duration = Duration::from_secs(180);

const CANCELLED: &str = "Wine setup cancelled.";
const NO_ROSETTA: &str =
    "The game needs Rosetta, which is not installed on this Mac. Open Terminal, run \
     softwareupdate --install-rosetta and press Play again.";

/// The first settings of a new prefix. Without a saved display mode the client puts its full-screen window
/// under the menu bar, so the bottom of the picture is cut off. The value itself is not used while
/// `video.exclusive` is off: any mode has the same effect, on any display.
const FIRST_SETTINGS: &str = "video.fullscreen=true\r\nvideo.exclusive=false\r\n\
     video.exclusiveDisplayMode=1920,1080,60\r\n";

fn home(data_root: &Path) -> PathBuf {
    data_root.join("wine")
}

fn runtime_dir(data_root: &Path) -> PathBuf {
    home(data_root).join(RUNTIME_ID)
}

pub fn wine_bin(data_root: &Path) -> PathBuf {
    runtime_dir(data_root).join("bin").join("wine")
}

pub fn wineserver_bin(data_root: &Path) -> PathBuf {
    runtime_dir(data_root).join("bin").join("wineserver")
}

pub fn prefix_dir(data_root: &Path) -> PathBuf {
    home(data_root).join("prefix")
}

/// True when Play can start the game without setting anything up first.
pub fn is_ready(data_root: &Path) -> bool {
    wine_bin(data_root).is_file() && prefix_is_ready(data_root)
}

fn prefix_is_ready(data_root: &Path) -> bool {
    fs::read_to_string(prefix_dir(data_root).join(PREFIX_MARKER))
        .is_ok_and(|id| id.trim() == RUNTIME_ID)
}

/// Download and unpack Wine and DXVK and make the prefix, whichever of them is missing.
pub fn install(
    data_root: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<(), String> {
    if cfg!(target_arch = "aarch64")
        && !Path::new("/Library/Apple/usr/share/rosetta/rosetta").exists()
    {
        return Err(NO_ROSETTA.to_string());
    }
    let root = home(data_root);
    fs::create_dir_all(&root).map_err(|e| format!("Could not create {}: {e}", root.display()))?;
    if !wine_bin(data_root).is_file() {
        let free = free_space(&root); // 0 = unknown
        if free > 0 && free < NEEDED_BYTES {
            return Err(format!(
                "Not enough free space for Wine: about {} MB are needed in {} and only {} MB are free.",
                NEEDED_BYTES / 1_000_000,
                root.display(),
                free / 1_000_000
            ));
        }
        clean_stale_work(&root);
        let work = Work::create(&root)?;
        fetch_runtime(&work.0, &runtime_dir(data_root), progress, cancel)?;
    }
    if !prefix_is_ready(data_root) {
        progress(95.0, "Setting up Wine\u{2026}");
        make_prefix(data_root, cancel)?;
    }
    progress(100.0, "Wine is ready.");
    Ok(())
}

/// A download folder of this process, removed however the work ends.
struct Work(PathBuf);

impl Work {
    fn create(root: &Path) -> Result<Work, String> {
        let dir = root.join(format!("{WORK_PREFIX}{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Remove what a launcher that crashed left behind. The folder name holds its process id: a folder whose
/// process is alive belongs to another window that is downloading now.
fn clean_stale_work(root: &Path) {
    let Ok(dir) = fs::read_dir(root) else { return };
    for e in dir.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(WORK_PREFIX))
            .and_then(|n| n.parse::<i32>().ok())
            .filter(|p| *p > 0)
        else {
            continue;
        };
        // SAFETY: signal 0 only asks whether the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Fill `work` and move the finished Wine to `target` in one step.
fn fetch_runtime(
    work: &Path,
    target: &Path,
    progress: &dyn Fn(f64, &str),
    cancel: &CancelToken,
) -> Result<(), String> {
    let wine_tar = work.join("wine.tar.xz");
    let dxvk_tar = work.join("dxvk.tar.gz");
    download(&DXVK, &dxvk_tar, &|_| {}, cancel)?;
    download(
        &WINE,
        &wine_tar,
        &|done| {
            progress(
                done as f64 * 85.0 / WINE.size as f64,
                &format!(
                    "Downloading Wine: {} of {} MB",
                    done / 1_000_000,
                    WINE.size / 1_000_000
                ),
            )
        },
        cancel,
    )?;
    progress(86.0, "Unpacking Wine\u{2026}");
    let unpacked = work.join("x");
    unpack(&wine_tar, &unpacked, cancel)?;
    unpack(&dxvk_tar, &unpacked, cancel)?;

    let wine = unpacked.join(WINE_IN_ARCHIVE);
    let dlls = wine.join("lib/wine/x86_64-windows");
    for dll in ["d3d11.dll", "d3d10core.dll"] {
        fs::copy(unpacked.join(DXVK_IN_ARCHIVE).join(dll), dlls.join(dll))
            .map_err(|e| format!("Could not put DXVK's {dll} in place: {e}"))?;
    }
    if !wine.join("bin/wine").is_file() {
        return Err("The Wine download did not contain Wine.".to_string());
    }
    // An incomplete folder of the same name has no bin/wine (checked by the caller): it is only in the way.
    let _ = fs::remove_dir_all(target);
    fs::rename(&wine, target).map_err(|e| format!("Could not move Wine into place: {e}"))
}

fn check_cancel(cancel: &CancelToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err(CANCELLED.to_string())
    } else {
        Ok(())
    }
}

/// Stream `what` to `dest`; an error unless the size and the SHA-256 are the pinned ones.
fn download(
    what: &Download,
    dest: &Path,
    progress: &dyn Fn(u64),
    cancel: &CancelToken,
) -> Result<(), String> {
    check_cancel(cancel)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .user_agent("WSLauncher/1.0")
        .tls_config(wslauncher_core::net::platform_tls())
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into();
    let mut resp = agent
        .get(what.url)
        .call()
        .map_err(|e| format!("{} could not be downloaded: {e}", what.name))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!(
            "{} could not be downloaded: the server answered {status}.",
            what.name
        ));
    }
    let out =
        fs::File::create(dest).map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
    copy_checked(
        what,
        &mut resp.body_mut().as_reader(),
        out,
        progress,
        cancel,
    )
}

fn copy_checked(
    what: &Download,
    from: &mut dyn Read,
    mut out: impl Write,
    progress: &dyn Fn(u64),
    cancel: &CancelToken,
) -> Result<(), String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut tick = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = from
            .read(&mut buf)
            .map_err(|e| format!("The {} download was interrupted: {e}", what.name))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > what.size {
            break; // not the pinned file: refused below
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Could not save the {} download: {e}", what.name))?;
        hasher.update(&buf[..n]);
        if tick.elapsed() > Duration::from_millis(250) {
            tick = Instant::now();
            progress(done);
        }
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if done != what.size || actual != what.sha256 {
        return Err(format!(
            "The {} download failed its checksum check, so it was not used. Try again.",
            what.name
        ));
    }
    Ok(())
}

/// Unpack with the system's `tar`, which reads both `.tar.xz` and `.tar.gz`.
fn unpack(archive: &Path, dest: &Path, cancel: &CancelToken) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("Could not create {}: {e}", dest.display()))?;
    let mut cmd = Command::new("/usr/bin/tar");
    cmd.arg("-xf").arg(archive).arg("-C").arg(dest);
    run_watching(cmd, None, cancel).map_err(|e| {
        if e == CANCELLED {
            e
        } else {
            format!("Unpacking failed: {e}")
        }
    })
}

/// Run a program to its end, in a process group of its own; a cancel or the time limit ends the group.
fn run_watching(
    mut cmd: Command,
    limit: Option<Duration>,
    cancel: &CancelToken,
) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    let began = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(status.to_string()),
            None => {}
        }
        let late = limit.is_some_and(|l| began.elapsed() > l);
        if late || cancel.is_cancelled() {
            // SAFETY: signals the group this child leads; the child is not reaped yet, so its id is not reused.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            return Err(if late {
                "it took too long".to_string()
            } else {
                CANCELLED.to_string()
            });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The variables every Wine program of ours runs with: our prefix, and no offer to install Mono or Gecko (the
/// game uses neither).
pub fn wine_env(data_root: &Path) -> [(&'static str, std::ffi::OsString); 3] {
    [
        ("WINEPREFIX", prefix_dir(data_root).into_os_string()),
        ("WINEDLLOVERRIDES", "mscoree,mshtml=".into()),
        ("WINEDEBUG", "-all,err+all".into()),
    ]
}

fn make_prefix(data_root: &Path, cancel: &CancelToken) -> Result<(), String> {
    let prefix = prefix_dir(data_root);
    fs::create_dir_all(&prefix)
        .map_err(|e| format!("Could not create {}: {e}", prefix.display()))?;
    let mut cmd = Command::new(wine_bin(data_root));
    cmd.args(["wineboot", "-u"]).envs(wine_env(data_root));
    if let Err(e) = run_watching(cmd, Some(PREFIX_TIMEOUT), cancel) {
        kill_prefix(data_root); // its helpers run in groups of their own
        return Err(if e == CANCELLED {
            e
        } else {
            format!("Wine could not be set up: {e}")
        });
    }
    seed_settings(&prefix)?;
    fs::write(prefix.join(PREFIX_MARKER), RUNTIME_ID)
        .map_err(|e| format!("Wine could not be set up: {e}"))
}

/// Write [`FIRST_SETTINGS`] for the player's Windows user, unless the game has saved settings already.
fn seed_settings(prefix: &Path) -> Result<(), String> {
    let users = prefix.join("drive_c").join("users");
    let failed = |e: std::io::Error| format!("The game's first settings could not be saved: {e}");
    for user in fs::read_dir(&users).map_err(failed)?.flatten() {
        let roaming = user.path().join("AppData").join("Roaming");
        if user.file_name() == "Public" || !roaming.is_dir() {
            continue;
        }
        let dir = roaming.join("NCSOFT").join("WildStar");
        let ini = dir.join("User.ini");
        if !ini.exists() {
            fs::create_dir_all(&dir).map_err(failed)?;
            fs::write(&ini, FIRST_SETTINGS).map_err(failed)?;
        }
    }
    Ok(())
}

/// End every program in our prefix.
pub fn kill_prefix(data_root: &Path) {
    let result = Command::new(wineserver_bin(data_root))
        .arg("-k")
        .envs(wine_env(data_root))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(e) = result {
        eprintln!("Could not stop Wine: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: Download = Download {
        name: "Test",
        url: "",
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };

    fn copy(body: &[u8], cancel: &CancelToken) -> (Result<(), String>, Vec<u8>) {
        let mut out = Vec::new();
        let r = copy_checked(&ABC, &mut &body[..], &mut out, &|_| {}, cancel);
        (r, out)
    }

    #[test]
    fn only_the_pinned_bytes_are_accepted() {
        let go = CancelToken::new();
        assert_eq!(copy(b"abc", &go), (Ok(()), b"abc".to_vec()));
        for bad in [&b"abd"[..], b"ab", b"abcd", b""] {
            let e = copy(bad, &go).0.unwrap_err();
            assert!(e.contains("checksum"), "{e}");
        }
    }

    #[test]
    fn a_cancel_stops_the_download_and_running_programs() {
        let stop = CancelToken::new();
        stop.cancel();
        assert_eq!(copy(b"abc", &stop).0, Err(CANCELLED.to_string()));
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let began = Instant::now();
        assert_eq!(run_watching(cmd, None, &stop), Err(CANCELLED.to_string()));
        assert!(began.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_program_that_fails_or_takes_too_long_is_an_error() {
        let go = CancelToken::new();
        assert!(run_watching(Command::new("/usr/bin/true"), None, &go).is_ok());
        assert!(run_watching(Command::new("/usr/bin/false"), None, &go).is_err());
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let e = run_watching(cmd, Some(Duration::from_millis(100)), &go).unwrap_err();
        assert!(e.contains("too long"), "{e}");
    }

    #[test]
    fn first_settings_are_written_once_and_never_over_the_players() {
        let tmp = tempfile::tempdir().unwrap();
        let users = tmp.path().join("drive_c/users");
        fs::create_dir_all(users.join("Public")).unwrap();
        fs::create_dir_all(users.join("me/AppData/Roaming")).unwrap();
        seed_settings(tmp.path()).unwrap();
        let ini = users.join("me/AppData/Roaming/NCSOFT/WildStar/User.ini");
        assert_eq!(fs::read_to_string(&ini).unwrap(), FIRST_SETTINGS);
        assert!(!users.join("Public/AppData").exists());
        fs::write(&ini, "video.fullscreen=false\r\n").unwrap();
        seed_settings(tmp.path()).unwrap();
        assert_eq!(
            fs::read_to_string(&ini).unwrap(),
            "video.fullscreen=false\r\n"
        );
    }

    #[test]
    fn ready_needs_wine_and_a_prefix_made_by_the_same_version() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(!is_ready(root));
        fs::create_dir_all(wine_bin(root).parent().unwrap()).unwrap();
        fs::write(wine_bin(root), b"").unwrap();
        fs::create_dir_all(prefix_dir(root)).unwrap();
        assert!(!is_ready(root));
        fs::write(prefix_dir(root).join(PREFIX_MARKER), "an-older-wine").unwrap();
        assert!(!is_ready(root));
        fs::write(prefix_dir(root).join(PREFIX_MARKER), RUNTIME_ID).unwrap();
        assert!(is_ready(root));
    }

    #[test]
    fn only_the_leftovers_of_dead_launchers_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
        let dead = tmp.path().join(format!("{WORK_PREFIX}{}", gone.id()));
        gone.wait().unwrap();
        let live = tmp
            .path()
            .join(format!("{WORK_PREFIX}{}", std::process::id()));
        let other = tmp.path().join("prefix");
        for d in [&dead, &live, &other] {
            fs::create_dir_all(d).unwrap();
        }
        clean_stale_work(tmp.path());
        assert!(!dead.exists() && live.exists() && other.exists());
    }
}
