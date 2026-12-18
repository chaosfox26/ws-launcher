//! The pure parts of the `--launch` helper (SPEC-B 3.6, SPEC-A 5.1): the "client window is gone" timer,
//! the wait-result classification and the `launch.log` line format. No OS calls here, so all of it is
//! unit-tested on Linux; the Windows helper (`platform/windows/launch_helper.rs`) drives it.
//! Owner: worker "win+cli".
#![cfg_attr(not(windows), allow(dead_code))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The helper polls the client process every 500 ms (MF:579).
pub const POLL_MS: u64 = 500;
/// After the client has shown a window, this long without any visible window ends the client (MF:585).
pub const GONE_LIMIT_MS: u64 = 5000;
/// How long the helper waits for the client to die after it was terminated (MF:588).
pub const TERMINATE_WAIT_MS: u32 = 5000;

/// What one poll of the client's windows means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tick {
    /// `Some(true)` = a window appeared, `Some(false)` = the windows went away. `None` = no change.
    /// Only changes are logged (`window shown` / `no window`).
    pub changed: Option<bool>,
    /// The client had a window, has had none for [`GONE_LIMIT_MS`]: end it now.
    pub terminate: bool,
}

/// The window-gone timer (SPEC-B 3.6). Call [`tick`](Self::tick) once per poll (every [`POLL_MS`]).
///
/// A client that never showed a window is never ended; a window that reappears resets the count; ten
/// polls in a row without a window (5 s) after one had been seen ends the client.
#[derive(Clone, Debug, Default)]
pub struct WindowWatch {
    /// The visibility seen by the previous poll (`had` in the C#).
    visible: bool,
    /// A window was seen at least once (`hadWindow`).
    ever_had_window: bool,
    gone_ms: u64,
}

impl WindowWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// `has_window`: the client process owns a visible top-level window right now (minimized counts).
    pub fn tick(&mut self, has_window: bool) -> Tick {
        let changed = (has_window != self.visible).then_some(has_window);
        self.visible = has_window;
        let mut terminate = false;
        if has_window {
            self.ever_had_window = true;
            self.gone_ms = 0;
        } else if self.ever_had_window {
            self.gone_ms += POLL_MS;
            terminate = self.gone_ms >= GONE_LIMIT_MS;
        }
        Tick { changed, terminate }
    }
}

/// `WaitForSingleObject` result codes (fixed Win32 values, spelled out so this compiles everywhere).
pub const WAIT_OBJECT_0: u32 = 0;
pub const WAIT_TIMEOUT: u32 = 258;
#[cfg(test)]
pub const WAIT_FAILED: u32 = 0xFFFF_FFFF;

/// What a `WaitForSingleObject(process, 500)` result means for the helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The client has exited: leave the loop and read its exit code.
    Exited,
    /// Still running: look at its windows and wait again.
    Timeout,
    /// The wait itself failed. The C# looped forever here (SPEC-B 3.6 quirk); the helper stops instead.
    Failed,
}

pub fn classify_wait(code: u32) -> WaitOutcome {
    match code {
        WAIT_OBJECT_0 => WaitOutcome::Exited,
        WAIT_TIMEOUT => WaitOutcome::Timeout,
        _ => WaitOutcome::Failed, // WAIT_FAILED, WAIT_ABANDONED, anything unexpected
    }
}

/// One `launch.log` line: `HH:mm:ss +<seconds, 1 decimal>s <message>` with a CRLF ending (SPEC-A 5.1).
/// `hms` is the local wall-clock time.
pub fn format_log_line(hms: (u32, u32, u32), elapsed: Duration, message: &str) -> String {
    // One decimal, rounded half away from zero like .NET's `F1`.
    let tenths = (elapsed.as_secs_f64() * 10.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02} +{}.{}s {message}\r\n",
        hms.0,
        hms.1,
        hms.2,
        tenths / 10,
        tenths % 10
    )
}

/// Append `line` to `path`, creating the file. Errors are returned; [`LaunchLog::note`] swallows them.
pub fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    f.write_all(line.as_bytes())
}

/// The helper's log (`launch.log` beside its own exe). Write errors are swallowed (MF:573-577).
pub struct LaunchLog {
    path: PathBuf,
    start: Instant,
    clock: fn() -> (u32, u32, u32),
}

impl LaunchLog {
    /// `clock` returns the local time of day (hour, minute, second).
    pub fn new(path: PathBuf, clock: fn() -> (u32, u32, u32)) -> Self {
        LaunchLog {
            path,
            start: Instant::now(),
            clock,
        }
    }

    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn note(&self, message: &str) {
        let line = format_log_line((self.clock)(), self.start.elapsed(), message);
        let _ = append_line(&self.path, &line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ticks: &[bool]) -> Vec<Tick> {
        let mut w = WindowWatch::new();
        ticks.iter().map(|&t| w.tick(t)).collect()
    }

    #[test]
    fn a_client_that_never_shows_a_window_is_never_ended() {
        let t = run(&[false; 100]);
        assert!(t.iter().all(|t| !t.terminate && t.changed.is_none()));
    }

    #[test]
    fn terminates_on_the_tenth_poll_without_a_window_after_one_was_seen() {
        let mut ticks = vec![true];
        ticks.extend([false; 10]);
        let t = run(&ticks);
        assert_eq!(
            t[0],
            Tick {
                changed: Some(true),
                terminate: false
            }
        );
        // polls 1..=9 without a window: no termination; the 10th (5000 ms) ends it
        assert_eq!(
            t[1],
            Tick {
                changed: Some(false),
                terminate: false
            }
        );
        assert!(t[2..10].iter().all(|t| !t.terminate && t.changed.is_none()));
        assert_eq!(
            t[10],
            Tick {
                changed: None,
                terminate: true
            }
        );
    }

    #[test]
    fn a_window_that_comes_back_resets_the_count() {
        let mut ticks = vec![true];
        ticks.extend([false; 9]); // 4500 ms gone
        ticks.push(true); // back
        ticks.extend([false; 9]); // 4500 ms again: still alive
        let t = run(&ticks);
        assert!(t.iter().all(|t| !t.terminate));
        // and one more poll without a window now ends it
        let mut w = WindowWatch::new();
        for &x in &ticks {
            w.tick(x);
        }
        assert!(w.tick(false).terminate);
    }

    #[test]
    fn only_changes_are_reported() {
        let t = run(&[false, true, true, false, false, true]);
        let changes: Vec<_> = t.iter().map(|t| t.changed).collect();
        assert_eq!(
            changes,
            vec![None, Some(true), None, Some(false), None, Some(true)]
        );
    }

    #[test]
    fn wait_results() {
        assert_eq!(classify_wait(0), WaitOutcome::Exited);
        assert_eq!(classify_wait(258), WaitOutcome::Timeout);
        assert_eq!(classify_wait(WAIT_FAILED), WaitOutcome::Failed);
        assert_eq!(classify_wait(0x80), WaitOutcome::Failed); // WAIT_ABANDONED_0
    }

    #[test]
    fn log_line_format() {
        assert_eq!(
            format_log_line((9, 5, 7), Duration::from_millis(1250), "started pid 42"),
            "09:05:07 +1.3s started pid 42\r\n"
        );
        assert_eq!(
            format_log_line((23, 59, 59), Duration::ZERO, "x"),
            "23:59:59 +0.0s x\r\n"
        );
        assert_eq!(
            format_log_line(
                (0, 0, 0),
                Duration::from_secs(125),
                "client exited, code -1"
            ),
            "00:00:00 +125.0s client exited, code -1\r\n"
        );
    }

    #[test]
    fn log_appends_lines_and_swallows_errors() {
        let dir = tempfile::tempdir().unwrap();
        let log = LaunchLog::new(dir.path().join("launch.log"), || (1, 2, 3));
        log.note("one");
        log.note("two");
        let text = std::fs::read_to_string(log.path()).unwrap();
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines.len(), 3); // two lines and the empty rest after the last CRLF
        assert!(lines[0].starts_with("01:02:03 +0.") && lines[0].ends_with("s one"));
        assert!(lines[1].ends_with("s two"));
        // a folder that does not exist: no panic, nothing written
        let bad = LaunchLog::new(dir.path().join("missing").join("launch.log"), || (0, 0, 0));
        bad.note("lost");
        assert!(!dir.path().join("missing").exists());
    }
}
