//! wslauncher-core: everything the WS Launcher does that is not UI.
//! Config, installer, archive/index reader, layout assembler, CDN client and live probe.
//! No UI, no platform process code. See `notes/spec/SPEC-A-core.md` for the behaviour reference.

pub mod error;
pub mod progress;

// Owner: worker "core-A" (settings, text rules, paths)
pub mod client;
pub mod config;
pub mod portable;
pub mod text;

// Owner: worker "core-B" (archive format, local mirror, installer)
pub mod archive;
pub mod install;
pub mod layout;

// Owner: worker "core-C" (web mirror, probe)
pub mod manifest;
pub mod probe;

pub mod mirror;
pub mod net;

pub use error::{Error, Result};
pub use progress::{CancelToken, Phase, Progress};
