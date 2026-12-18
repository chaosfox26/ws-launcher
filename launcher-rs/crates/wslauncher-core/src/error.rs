//! Error type shared by all of wslauncher-core.

use std::fmt;
use std::path::Path;

/// All failures. `Cancelled` is not a failure to report loudly: it maps to the text "Install canceled.".
#[derive(Debug)]
pub enum Error {
    /// The user (or the program exit) cancelled the job.
    Cancelled,
    /// Anything else, with a message that is safe to show to the player (the CDN address is NOT yet
    /// scrubbed; the UI layer applies `text::hide_cdn_host`).
    Msg(String),
    Io(std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::Cancelled)
    }

    /// A disk error that says what was being done and to which file or folder, so the player does not
    /// get a bare "No space left on device (os error 28)": `Could not <action> <path>: <system text>.`
    /// plus a next step for the failures that have an obvious one. `action` is a plain verb phrase such
    /// as "write", "create the folder", "move into place".
    pub fn io_at(action: &str, path: &Path, e: &std::io::Error) -> Self {
        let hint = match e.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
                " Free some space on that drive and try again."
            }
            std::io::ErrorKind::PermissionDenied => {
                " WS Launcher is not allowed to change it: check the folder's permissions or pick another data folder."
            }
            std::io::ErrorKind::ReadOnlyFilesystem => {
                " That drive is read-only: pick another data folder."
            }
            _ => "",
        };
        // A system text that already ends like a sentence must not get a second full stop.
        let text = e.to_string();
        let text = text.trim_end().trim_end_matches('.');
        Error::Msg(format!(
            "Could not {action} {}: {text}.{hint}",
            path.display()
        ))
    }

    /// Adds the action and the path to a bare disk error (`Error::Io`); every other kind is returned as
    /// it is (a message already says what it needs to, and `Cancelled` must stay `Cancelled`).
    pub fn at(self, action: &str, path: &Path) -> Self {
        match self {
            Error::Io(e) => Error::io_at(action, path, &e),
            other => other,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled => write!(f, "Install canceled."),
            Error::Msg(m) => write!(f, "{m}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error as IoError, ErrorKind};

    #[test]
    fn io_at_names_the_action_and_the_path_and_keeps_the_system_text() {
        let e = IoError::other("disk on fire");
        let m = Error::io_at("write", Path::new("/data/cache/blocks.pack.part"), &e).to_string();
        assert_eq!(
            m,
            "Could not write /data/cache/blocks.pack.part: disk on fire."
        );
    }

    #[test]
    fn io_at_does_not_double_the_full_stop_of_the_system_text() {
        let e = IoError::other("disk on fire.");
        let m = Error::io_at("write", Path::new("/d/x"), &e).to_string();
        assert_eq!(m, "Could not write /d/x: disk on fire.");
    }

    #[test]
    fn io_at_adds_a_next_step_for_the_common_failures() {
        let p = Path::new("/d/x");
        let full = Error::io_at("write", p, &IoError::from(ErrorKind::StorageFull)).to_string();
        assert!(full.starts_with("Could not write /d/x: "), "{full}");
        assert!(
            full.ends_with("Free some space on that drive and try again."),
            "{full}"
        );
        let denied =
            Error::io_at("create", p, &IoError::from(ErrorKind::PermissionDenied)).to_string();
        assert!(
            denied.contains("check the folder's permissions"),
            "{denied}"
        );
        let ro =
            Error::io_at("create", p, &IoError::from(ErrorKind::ReadOnlyFilesystem)).to_string();
        assert!(ro.contains("read-only"), "{ro}");
    }

    #[test]
    fn at_wraps_only_disk_errors() {
        let p = Path::new("/d/x");
        let wrapped = Error::Io(IoError::other("boom")).at("read", p);
        assert_eq!(wrapped.to_string(), "Could not read /d/x: boom.");
        assert!(matches!(wrapped, Error::Msg(_)));
        assert!(Error::Cancelled.at("read", p).is_cancelled());
        assert_eq!(
            Error::msg("already plain").at("read", p).to_string(),
            "already plain"
        );
    }
}
