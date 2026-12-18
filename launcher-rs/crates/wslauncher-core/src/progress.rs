//! Progress reports and cancellation shared by installer, downloader and UI.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Phase names are the same strings the C# bridge used: prepare, download, compile, done (+ proton, UI side).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Prepare,
    Download,
    Compile,
    Done,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Prepare => "prepare",
            Phase::Download => "download",
            Phase::Compile => "compile",
            Phase::Done => "done",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub phase: Phase,
    /// 0.0 ..= 100.0 (the UI clamps; the installer does not).
    pub percent: f64,
    pub label: String,
}

impl Progress {
    pub fn new(phase: Phase, percent: f64, label: impl Into<String>) -> Self {
        Progress {
            phase,
            percent,
            label: label.into(),
        }
    }
}

/// Cheap cloneable cancel flag.
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// `Err(Error::Cancelled)` when cancelled.
    pub fn check(&self) -> crate::Result<()> {
        if self.is_cancelled() {
            Err(crate::Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Progress sink. `&dyn Fn(Progress) + Sync` so worker threads can report too.
pub type Report<'a> = &'a (dyn Fn(Progress) + Sync);
