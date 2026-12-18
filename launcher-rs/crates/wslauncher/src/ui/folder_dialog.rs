//! The folder dialog, and what happens to the folder it returns.
//!
//! The system's own picker (rfd: the desktop portal on Linux) comes first. On Linux, if that could not have
//! been shown (no session bus, or it came back in under half a second, which no person cancelling a dialog
//! does), `kdialog` and then `zenity` are tried (owner's ruling, 16 Dec 2026).
//!
//! Two things the window needs from here beyond "a path":
//! * the controller's `HostResult::Path` is text, so a folder whose name is not valid UTF-8 cannot be passed
//!   on unchanged. It is refused with a clear message instead of being changed silently into another
//!   folder (failure-paths-12);
//! * the `kdialog`/`zenity` child is kept in a slot, so closing the launcher can end it instead of leaving
//!   a dialog on screen that answers nobody (concurrency-5).

use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};

/// What the folder dialog came back with.
#[derive(Debug, PartialEq, Eq)]
pub enum Picked {
    Folder(String),
    Cancelled,
    /// A folder was chosen, but its name is not valid text, so it cannot be handed on unchanged.
    NotText,
}

/// The message for a pick that was refused because the name is not valid text.
pub const NOT_TEXT_NOTICE: &str = "That folder's name has characters this launcher cannot pass on safely, so it was not used. Please choose another folder, or rename that one.";

/// A picked path as text, if its name is valid UTF-8 (never a lossy copy).
pub fn path_as_text(path: PathBuf) -> Picked {
    match path.into_os_string().into_string() {
        Ok(s) => Picked::Folder(s),
        Err(_) => Picked::NotText,
    }
}

/// What a dialog program printed: one path and a line break. No path means cancelled.
#[cfg(target_os = "linux")]
pub fn output_as_folder(stdout: Vec<u8>) -> Picked {
    let mut bytes = stdout;
    while bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    if bytes.is_empty() {
        return Picked::Cancelled;
    }
    match String::from_utf8(bytes) {
        Ok(s) => Picked::Folder(s),
        Err(_) => Picked::NotText,
    }
}

/// The dialog child that is running, shared with the window so it can end it.
#[derive(Default)]
pub struct DialogSlot {
    child: Option<Child>,
    /// The launcher is closing: no dialog may be started or kept.
    closed: bool,
}

pub type SharedDialog = Arc<Mutex<DialogSlot>>;

fn lock(slot: &SharedDialog) -> MutexGuard<'_, DialogSlot> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

/// The launcher is closing: end a running dialog and refuse new ones.
pub fn end_dialog(slot: &SharedDialog) {
    let mut s = lock(slot);
    s.closed = true;
    if let Some(mut child) = s.child.take() {
        let _ = child.kill();
        let _ = child.wait(); // reap it, so no zombie is left behind
    }
}

/// End the dialog program that is running now, but leave the slot open for the next dialog. Used when the
/// controller gave up waiting for an answer.
pub fn cancel_running(slot: &SharedDialog) {
    let mut s = lock(slot);
    if let Some(mut child) = s.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The folder dialog. `slot` holds the `kdialog`/`zenity` child while one is open.
pub fn pick_folder(title: &str, start: &str, slot: &SharedDialog) -> Picked {
    let start_ok = !start.is_empty() && std::path::Path::new(start).is_dir();
    let began = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    #[cfg(not(target_os = "linux"))]
    let bus = true;
    if lock(slot).closed {
        return Picked::Cancelled;
    }
    if bus {
        let mut dlg = rfd::FileDialog::new().set_title(title);
        if start_ok {
            dlg = dlg.set_directory(start);
        }
        if let Some(p) = dlg.pick_folder() {
            return path_as_text(p);
        }
        if began.elapsed() >= std::time::Duration::from_millis(500) {
            return Picked::Cancelled; // the dialog was shown and the player cancelled it
        }
    }
    #[cfg(target_os = "linux")]
    {
        fallback_pick_folder(title, if start_ok { start } else { "" }, slot)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = slot; // only the Linux fallback runs a child process
        Picked::Cancelled
    }
}

/// How one dialog program ended.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum Ran {
    /// The program is not installed (try the next one).
    NotInstalled,
    /// Any exit that is not success: cancelled, or ended because the launcher closed.
    Cancelled,
    /// Exit 0, with what it printed.
    Done(Vec<u8>),
}

/// Run a dialog program and wait for it. The child sits in `slot` while it runs, so `end_dialog` can kill it.
#[cfg(target_os = "linux")]
fn run_dialog_child(prog: &str, args: &[String], slot: &SharedDialog) -> Ran {
    use std::io::Read;
    let Ok(mut child) = std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Ran::NotInstalled;
    };
    let stdout = child.stdout.take();
    {
        let mut s = lock(slot);
        if s.closed {
            // the launcher began closing between the check and the start
            let _ = child.kill();
            let _ = child.wait();
            return Ran::Cancelled;
        }
        s.child = Some(child);
    }
    // ends when the program exits (or is killed by `end_dialog`) and its output pipe closes
    let mut out = Vec::new();
    if let Some(mut pipe) = stdout {
        let _ = pipe.read_to_end(&mut out);
    }
    // `end_dialog` takes the child out of the slot when it kills it: then there is nothing to wait for
    let child = lock(slot).child.take();
    match child.map(|mut c| c.wait()) {
        Some(Ok(status)) if status.success() => Ran::Done(out),
        _ => Ran::Cancelled,
    }
}

/// `kdialog`, then `zenity`. Exit 0 with a path: chosen. Any other exit: cancelled. Not installed: the next.
#[cfg(target_os = "linux")]
fn fallback_pick_folder(title: &str, start: &str, slot: &SharedDialog) -> Picked {
    let home = std::env::var("HOME").unwrap_or_default();
    let from = if start.is_empty() {
        home.as_str()
    } else {
        start
    };
    let tries: [(&str, Vec<String>); 2] = [
        (
            "kdialog",
            vec![
                "--title".into(),
                title.into(),
                "--getexistingdirectory".into(),
                from.into(),
            ],
        ),
        (
            "zenity",
            vec![
                "--file-selection".into(),
                "--directory".into(),
                format!("--title={title}"),
                format!("--filename={}/", from.trim_end_matches('/')),
            ],
        ),
    ];
    for (prog, args) in tries {
        match run_dialog_child(prog, &args, slot) {
            Ran::NotInstalled => continue,
            Ran::Cancelled => return Picked::Cancelled,
            Ran::Done(out) => return output_as_folder(out),
        }
    }
    eprintln!("No folder dialog could be shown (no desktop portal, kdialog or zenity).");
    Picked::Cancelled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_text_path_is_passed_on_unchanged() {
        assert_eq!(
            path_as_text(PathBuf::from("/data/games/WildStar")),
            Picked::Folder("/data/games/WildStar".into())
        );
        assert_eq!(
            path_as_text(PathBuf::from("/data/\u{6e38}\u{620f}")),
            Picked::Folder("/data/\u{6e38}\u{620f}".into())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_dialog_program_printed_is_passed_on_unchanged() {
        assert_eq!(
            output_as_folder(b"/data/games\n".to_vec()),
            Picked::Folder("/data/games".into())
        );
        // names with letters outside Latin are valid text and must survive as they are
        assert_eq!(
            output_as_folder("/data/\u{6e38}\u{620f}\n".as_bytes().to_vec()),
            Picked::Folder("/data/\u{6e38}\u{620f}".into())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nothing_printed_means_cancelled() {
        assert_eq!(output_as_folder(Vec::new()), Picked::Cancelled);
        assert_eq!(output_as_folder(b"\n".to_vec()), Picked::Cancelled);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_is_refused_not_changed() {
        // 0xff is never valid UTF-8; a lossy copy would turn it into U+FFFD, a different folder
        assert_eq!(
            output_as_folder(b"/data/ab\xffcd\n".to_vec()),
            Picked::NotText
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_picked_path_with_invalid_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let bad = PathBuf::from(std::ffi::OsString::from_vec(b"/data/ab\xffcd".to_vec()));
        assert_eq!(path_as_text(bad), Picked::NotText);
    }

    #[test]
    fn the_refusal_message_says_what_to_do() {
        assert!(NOT_TEXT_NOTICE.contains("choose another folder"));
    }

    #[cfg(target_os = "linux")]
    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dialog_program_that_prints_a_path_is_read() {
        let slot = SharedDialog::default();
        let r = run_dialog_child("sh", &args(&["-c", "printf '/x/y\\n'"]), &slot);
        assert_eq!(r, Ran::Done(b"/x/y\n".to_vec()));
        assert!(lock(&slot).child.is_none(), "nothing is left in the slot");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dialog_program_that_fails_is_a_cancel_and_a_missing_one_is_skipped() {
        let slot = SharedDialog::default();
        assert_eq!(
            run_dialog_child("sh", &args(&["-c", "exit 1"]), &slot),
            Ran::Cancelled
        );
        assert_eq!(
            run_dialog_child("wsl-no-such-dialog-program", &[], &slot),
            Ran::NotInstalled
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn closing_the_launcher_ends_a_dialog_that_is_still_open() {
        use std::time::{Duration, Instant};
        let slot = SharedDialog::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = {
            let slot = slot.clone();
            std::thread::spawn(move || {
                // stands in for a dialog nobody answers
                let r = run_dialog_child("sleep", &args(&["60"]), &slot);
                let _ = tx.send(r);
            })
        };
        // wait until the child is running and kept in the slot
        let t0 = Instant::now();
        let pid = loop {
            if let Some(c) = lock(&slot).child.as_ref() {
                break c.id();
            }
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "the child never started"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let proc = format!("/proc/{pid}");
        assert!(
            std::path::Path::new(&proc).exists(),
            "the dialog is running"
        );
        end_dialog(&slot);
        let r = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the dialog thread ended after the launcher closed");
        assert_eq!(r, Ran::Cancelled);
        worker.join().unwrap();
        assert!(
            !std::path::Path::new(&proc).exists(),
            "the dialog process is gone (and reaped)"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_dialog_is_started_after_the_launcher_began_closing() {
        let slot = SharedDialog::default();
        end_dialog(&slot);
        let t0 = std::time::Instant::now();
        assert_eq!(
            pick_folder("t", "", &slot),
            Picked::Cancelled,
            "pick_folder refuses at once"
        );
        assert_eq!(
            run_dialog_child("sleep", &args(&["60"]), &slot),
            Ran::Cancelled
        );
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
        assert!(lock(&slot).child.is_none());
    }
}
