//! Platform facade. The platform is chosen at build time: Linux has Proton and the desktop entry,
//! Windows starts the client directly. Owner of this file: worker "ctrl"; of `linux/`: worker "linux";
//! of `windows/`: worker "win+cli".
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

/// Everything Play needs, already resolved by the controller.
#[derive(Clone, Debug)]
pub struct PlayRequest {
    /// Full path of WildStar64.exe (or WildStar32.exe).
    pub client: PathBuf,
    pub host: String,
    pub language: String,
    /// The launcher's data folder (Portable root).
    #[cfg_attr(windows, allow(dead_code))]
    pub data_root: PathBuf,
    /// Linux: the resolved Proton folder (contains `proton`). Empty elsewhere.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub proton_dir: String,
    /// Linux: the saved ProtonPrefix ("" = `<data_root>/proton`, or `<per-user data folder>/proton` when the data
    /// folder refuses the symbolic links Proton needs, see `linux::storage`). Empty elsewhere.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub proton_prefix: String,
}

/// The client's command line, token by token (SPEC-B 3.2). Always begins with `/auth`.
pub fn play_args(host: &str, language: &str) -> Vec<String> {
    [
        "/auth",
        host,
        "/authNc",
        host,
        "/lang",
        language,
        "/patcher",
        host,
        "/SettingsKey",
        "WildStar",
        "/realmDataCenterId",
        "9",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// True on builds that play through Proton (Linux). Windows starts the client directly.
pub const HAS_PROTON: bool = cfg!(target_os = "linux");

/// Exit: close every game this launcher started that is still running (owner's ruling, 16 Dec 2026).
/// The controller calls it through `ControllerOptions::stop_games`, so tests can replace it.
pub fn stop_started_games() {
    #[cfg(target_os = "linux")]
    linux::play::stop_started();
    #[cfg(target_os = "macos")]
    macos::play::stop_started();
    #[cfg(windows)]
    windows::play::stop_started();
}

/// Open an `https://` page in the default browser (the Register button). Only `https://` addresses
/// are accepted. Linux tries `xdg-open`, then `gio open`, then `kde-open` (and can take a couple of
/// seconds to be sure one worked); macOS uses `open`; Windows asks the shell.
pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("not an https address".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        let tries: [&[&str]; 3] = [&["xdg-open"], &["gio", "open"], &["kde-open"]];
        open_with(&tries, url)
    }
    #[cfg(target_os = "macos")]
    {
        open_with(&[&["/usr/bin/open"]], url)
    }
    #[cfg(windows)]
    {
        windows::sys::shell_open(url)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err("opening a browser is not supported on this platform".to_string())
    }
}

/// How long an opener may run before it counts as "the browser is opening" (some openers stay in the
/// foreground for as long as the browser lives), and how often it is looked at meanwhile.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const OPENER_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(any(target_os = "linux", target_os = "macos"))]
const OPENER_POLL: std::time::Duration = std::time::Duration::from_millis(25);

#[cfg(target_os = "linux")]
const NO_OPENER: &str = "no xdg-open, gio or kde-open found";
#[cfg(target_os = "macos")]
const NO_OPENER: &str = "the open command was not found";

/// Linux and macOS: run the openers in order until one works. Each entry is a program and its leading arguments;
/// the address is appended. An opener that exits with success is done; one that exits with an error is
/// remembered and the next is tried; one still running after `OPENER_WINDOW` counts as working (and is
/// reaped in the background, so it never lingers as a zombie). Takes up to about 2 s per opener, so
/// callers must not run it where something waits.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_with(tries: &[&[&str]], url: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let mut last_failure: Option<String> = None;
    for t in tries {
        let spawned = Command::new(t[0])
            .args(&t[1..])
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else {
            continue; // not installed: try the next one
        };
        let deadline = Instant::now() + OPENER_WINDOW;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    last_failure = Some(match status.code() {
                        Some(code) => format!("opener exited with {code}"),
                        None => "opener was stopped by a signal".to_string(),
                    });
                    break;
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(OPENER_POLL),
                Ok(None) => {
                    // Still running: the browser is on its way. Reap it when it ends.
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Err(e) => {
                    last_failure = Some(format!("opener could not be checked: {e}"));
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    break;
                }
            }
        }
    }
    Err(last_failure.unwrap_or_else(|| NO_OPENER.to_string()))
}

/// Start the game detached (SPEC-B 3). `Ok(())` once it was spawned; `Err(text)` is shown as a toast.
/// Linux goes through Proton, macOS through Wine, Windows calls `CreateProcessW` directly. The controller calls this
/// through `ControllerOptions::play`, so tests can replace it with a recorder.
pub fn play(req: &PlayRequest) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        linux::play::play(req)
    }
    #[cfg(target_os = "macos")]
    {
        macos::play::play(req)
    }
    #[cfg(windows)]
    {
        windows::play::play(req)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = req;
        Err("Play is not supported on this platform.".to_string())
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const URL: &str = "https://example.test/";

    #[test]
    fn an_opener_that_exits_with_an_error_is_a_failure() {
        let e = open_with(&[&["false"]], URL).unwrap_err();
        assert!(e.contains("exited with"), "{e}");
    }

    #[test]
    fn an_opener_that_exits_cleanly_is_ok() {
        assert_eq!(open_with(&[&["true"]], URL), Ok(()));
    }

    #[test]
    fn a_failing_opener_falls_through_to_the_next_one() {
        assert_eq!(open_with(&[&["false"], &["true"]], URL), Ok(()));
    }

    #[test]
    fn a_missing_program_gives_the_not_found_text() {
        assert_eq!(
            open_with(&[&["wsl-no-such-opener-program"]], URL),
            Err(NO_OPENER.to_string())
        );
    }

    #[test]
    fn a_missing_program_is_skipped_for_the_next_one() {
        assert_eq!(
            open_with(&[&["wsl-no-such-opener-program"], &["true"]], URL),
            Ok(())
        );
    }

    #[test]
    fn an_opener_that_keeps_running_is_taken_as_working_after_about_two_seconds() {
        let started = Instant::now();
        // the address becomes `$0` of the shell, which ignores it
        assert_eq!(open_with(&[&["sh", "-c", "sleep 5"]], URL), Ok(()));
        let took = started.elapsed();
        assert!(took < Duration::from_millis(4000), "{took:?}");
        assert!(took >= Duration::from_millis(1500), "{took:?}");
    }

    #[test]
    fn only_https_addresses_are_opened() {
        assert_eq!(
            open_url("http://example.test/"),
            Err("not an https address".to_string())
        );
    }
}
