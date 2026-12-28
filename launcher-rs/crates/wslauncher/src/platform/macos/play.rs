//! Play through Wine. The game must be started by the Windows helper (`WSLauncher Starter.exe --launch`):
//! its command line has to begin with `/auth`, and Wine's own start puts the program name in front, which
//! makes the client open NCSOFT's old patcher instead.
use super::{runtime, wine};
use crate::platform::{play_args, PlayRequest};
use std::ffi::OsString;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// A log above this size is moved aside when the next start opens it.
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

/// The games this launcher started: the process group of the starter, and the data folder it runs from.
static STARTED: Mutex<Vec<(i32, PathBuf)>> = Mutex::new(Vec::new());

/// `Z:` + the full path with `/` turned into `\`: a path as Wine programs see it.
fn windows_path(path: &Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    format!("Z:{}", full.to_string_lossy().replace('/', "\\"))
}

fn arguments(req: &PlayRequest, helper: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        helper.into(),
        "--launch".into(),
        windows_path(&req.client).into(),
    ];
    args.extend(
        play_args(&req.host, &req.language)
            .into_iter()
            .map(Into::into),
    );
    args
}

fn open_log(path: &Path) -> std::io::Result<fs::File> {
    if fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = fs::rename(path, path.with_extension("txt.1"));
    }
    fs::OpenOptions::new().create(true).append(true).open(path)
}

/// Start the game detached; `Ok(())` once spawned. The controller made sure that Wine is ready.
pub fn play(req: &PlayRequest) -> Result<(), String> {
    let helper = runtime::ensure_helper(&req.data_root)?;
    start(req, &helper).map_err(|e| format!("Could not launch the client: {e}"))
}

fn start(req: &PlayRequest, helper: &Path) -> std::io::Result<()> {
    let logs = req.data_root.join("logs");
    let shaders = req.data_root.join("wine").join("shader-cache");
    fs::create_dir_all(&logs)?;
    fs::create_dir_all(&shaders)?;
    let log = open_log(&logs.join("wine.txt"))?;

    let mut cmd = Command::new(wine::wine_bin(&req.data_root));
    cmd.args(arguments(req, helper))
        .envs(wine::wine_env(&req.data_root))
        .env("DXVK_STATE_CACHE_PATH", windows_path(&shaders))
        .env("DXVK_LOG_LEVEL", "warn")
        .env("DXVK_LOG_PATH", windows_path(&logs))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if let Some(dir) = req.client.parent() {
        cmd.current_dir(dir);
    }
    // SAFETY: setsid is async-signal-safe and touches nothing of the parent. In a session of its own the game
    // outlives a terminal the launcher was started from.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    STARTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push((child.id() as i32, req.data_root.clone()));
    std::thread::spawn(move || child.wait()); // reaped, so it does not stay a zombie
    Ok(())
}

/// The starter stays in the group it was started in and lives as long as the game does.
fn group_is_alive(pgid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the group has a process.
    unsafe { libc::kill(-pgid, 0) == 0 }
}

/// Exit: close the games this launcher started. Wine hides which start its processes belong to (it writes the
/// program name over their environment), so the whole prefix is ended, but only while a game of ours still
/// runs. A second launcher window that shares this data folder shares the prefix, and loses its game too.
pub fn stop_started() {
    let started = std::mem::take(&mut *STARTED.lock().unwrap_or_else(|p| p.into_inner()));
    let mut roots: Vec<PathBuf> = started
        .into_iter()
        .filter(|(pgid, _)| group_is_alive(*pgid))
        .map(|(_, root)| root)
        .collect();
    roots.dedup();
    for root in roots {
        wine::kill_prefix(&root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starter_gets_the_windows_path_and_then_the_game_tokens() {
        let req = PlayRequest {
            client: PathBuf::from("/Users/me/My Games/Client64/WildStar64.exe"),
            host: "play.example.test".into(),
            language: "de".into(),
            data_root: PathBuf::from("/data"),
            proton_dir: String::new(),
            proton_prefix: String::new(),
        };
        let args = arguments(&req, Path::new("/data/runtime/Starter.exe"));
        assert_eq!(args[0], "/data/runtime/Starter.exe");
        assert_eq!(args[1], "--launch");
        assert_eq!(args[2], r"Z:\Users\me\My Games\Client64\WildStar64.exe");
        assert_eq!(args[3], "/auth");
        assert_eq!(args[4], "play.example.test");
        assert_eq!(args.len(), 3 + 12);
    }

    #[test]
    fn a_group_is_alive_until_its_last_process_ends() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        assert!(group_is_alive(pgid));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!group_is_alive(pgid));
    }
}
