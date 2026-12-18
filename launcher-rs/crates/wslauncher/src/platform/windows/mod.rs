//! Windows-only code: direct CreateProcessW play and the `--launch` helper mode. Owner: worker "win+cli".
pub mod launch_helper;
pub mod play;
pub(crate) mod sys;

pub use sys::{attach_parent_console, show_error_box, wine_version};
