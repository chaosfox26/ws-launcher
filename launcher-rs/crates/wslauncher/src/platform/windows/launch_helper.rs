//! `--launch <exe> <args...>` (SPEC-B 3.4, 3.6): the Windows starter that Proton runs on Linux. It starts
//! the client with a command line that begins with `/auth`, waits for it, and ends it five seconds after
//! the client's last window went away (the game's own Exit leaves the process behind under Proton).
//! Owner: worker "win+cli".
use super::sys;
use crate::cmdline::parse_launch;
use crate::launch_watch::{
    classify_wait, LaunchLog, WaitOutcome, WindowWatch, POLL_MS, TERMINATE_WAIT_MS,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
};

/// `launch.log` lives beside the helper's own exe (`<data>/runtime/launch.log` under Proton).
fn log_path() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("launch.log")
}

/// `args` are the arguments after `--launch`: the client exe, then its command line tokens.
/// Returns the helper's exit code: the client's exit code, 1 when the client could not be started or the
/// wait failed, 2 for a missing exe argument.
pub fn run(args: &[String]) -> i32 {
    let Some(req) = parse_launch(args) else {
        eprintln!("--launch needs the path of the client exe");
        return 2;
    };
    let log = LaunchLog::new(log_path(), sys::local_hms);
    if let Some(v) = sys::wine_version() {
        log.note(&format!("running under Wine {v}"));
    }
    let cwd = Path::new(&req.exe).parent();
    let child = match sys::create_process(OsStr::new(&req.exe), &req.command_line, cwd) {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("Could not launch the client: {e}");
            eprintln!("{msg}");
            log.note(&msg);
            return 1;
        }
    };
    let process = child.process.raw();
    log.note(&format!("started pid {}", child.pid));

    let mut watch = WindowWatch::new();
    loop {
        // SAFETY: `process` is a valid process handle owned by `child` for the whole loop.
        let waited = unsafe { WaitForSingleObject(process, POLL_MS as u32) };
        match classify_wait(waited) {
            WaitOutcome::Exited => break,
            WaitOutcome::Failed => {
                let why = sys::last_error_text();
                log.note(&format!("waiting for the client failed ({why})"));
                eprintln!("Waiting for the client failed: {why}");
                return 1;
            }
            WaitOutcome::Timeout => {}
        }
        let tick = watch.tick(sys::has_visible_window(child.pid));
        if let Some(shown) = tick.changed {
            log.note(if shown { "window shown" } else { "no window" });
        }
        if tick.terminate {
            log.note("window gone 5 s: ending the client");
            // SAFETY: as above.
            unsafe {
                TerminateProcess(process, 0);
                WaitForSingleObject(process, TERMINATE_WAIT_MS);
            }
            break;
        }
    }

    let mut code: u32 = 0;
    // SAFETY: as above; `code` is a valid out pointer. A failing call leaves the 0 (C#: `ok ? code : 0`).
    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
        code = 0;
    }
    let code = code as i32; // unchecked cast, like the C#
    log.note(&format!("client exited, code {code}"));
    code
}
