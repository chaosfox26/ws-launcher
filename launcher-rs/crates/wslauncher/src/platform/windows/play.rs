//! Direct start of the client (SPEC-B 3.3). Owner: worker "win+cli".
use super::sys;
use crate::cmdline::build_command_line;
use crate::platform::{play_args, PlayRequest};

/// Start the game detached; Ok(()) once spawned. Err(text) is shown as a toast.
///
/// `CreateProcessW` with the client exe as `lpApplicationName` and a command line that STARTS with `/auth`
/// (no program name in front: the client hands off to the old patcher otherwise), working folder = the
/// client's folder. The process handle is kept so Exit can close the game (owner's ruling, 16 Dec 2026).
pub fn play(req: &PlayRequest) -> Result<(), String> {
    let command_line = build_command_line(&play_args(&req.host, &req.language));
    let child = sys::create_process(req.client.as_os_str(), &command_line, req.client.parent())
        .map_err(|e| format!("Could not launch the client: {e}"))?;
    let mut started = STARTED.lock().unwrap_or_else(|p| p.into_inner());
    // Games that have already ended are not kept: their handles would otherwise stay open until Exit.
    started.retain(sys::is_running);
    started.push(child);
    Ok(())
}

/// Games started by this launcher (their process handles).
static STARTED: std::sync::Mutex<Vec<sys::Child>> = std::sync::Mutex::new(Vec::new());

/// Exit: end every game this launcher started that is still running. Dropping each `Child` closes its handle.
pub fn stop_started() {
    let started: Vec<sys::Child> =
        std::mem::take(&mut *STARTED.lock().unwrap_or_else(|p| p.into_inner()));
    for child in started {
        sys::terminate(&child);
    }
}
