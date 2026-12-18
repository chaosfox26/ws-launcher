//! WS Launcher entry point: picks the mode from the command line.
//!   (no args)                      the window
//!   --install <dir> --source ...   headless install (cli.rs)
//!   --launch <exe> <args...>       Windows game starter used by the Linux build through Proton
//!   --install-desktop-entry / --remove-desktop-entry   Linux only
//!   --version, --self-check        non-GUI checks

// Windows: a GUI-subsystem program, so no console window appears for the window or for the `--launch`
// helper that Proton runs; the text modes attach to the parent's console (platform::windows::attach_parent_console).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod cli;
mod cmdline;
mod controller;
mod launch_watch;
mod model;
mod platform;
mod ui;

fn main() {
    // `args_os`, not `args`: an argument that is not valid UTF-8 must be refused, not panic.
    std::process::exit(cli::main_dispatch_os(std::env::args_os().skip(1)));
}
