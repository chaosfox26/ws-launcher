//! WS Launcher setup: a per-user Windows installer for the launcher (no admin rights, no extra tools).
//!
//! Install: copies the embedded launcher to `%LOCALAPPDATA%\Programs\WS Launcher`, copies itself there as
//! `uninstall.exe`, adds Start menu (and, if wanted, desktop) shortcuts and the "Installed apps" entry.
//! It also installs the licence text and the third-party notices beside the launcher.
//! Running it again updates the launcher and keeps the launcher's settings and downloads (`data`).
#![cfg_attr(windows, windows_subsystem = "windows")]

// Used by `win` (Windows only); on other platforms only its tests use it.
#[cfg_attr(not(windows), allow(dead_code))]
mod plan;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    // An argument that is not valid text is refused with a message and exit code 2 (never a panic).
    let args = match plan::text_arguments(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err((message, silent)) => std::process::exit(win::refuse_arguments(&message, silent)),
    };
    // The program's own name decides what no arguments mean: `uninstall.exe` uninstalls, never installs.
    let program = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    std::process::exit(win::run(plan::parse_args_for(&program, &args)));
}

#[cfg(not(windows))]
fn main() {
    // Built on other platforms only so the workspace compiles and the plan's tests run.
    let _ = plan::parse_args(&[]);
    eprintln!("{}\n\nThis installer runs on Windows only.", plan::USAGE);
    std::process::exit(2);
}
