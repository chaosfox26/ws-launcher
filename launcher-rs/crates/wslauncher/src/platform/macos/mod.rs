//! macOS-only code: the pinned Wine and DXVK, and Play through them.
pub mod play;
pub mod wine;

/// The embedded Windows helper ("game starter") is the same as on Linux.
#[path = "../linux/runtime.rs"]
pub mod runtime;
