//! Mirror sources: where the installer gets blocks, named indexes, layouts and Wildstar.exe from.
//! `LocalMirrorSource` reads a mirror folder; `HttpMirrorSource` downloads a mirror into a cache folder
//! and then delegates to a `LocalMirrorSource` over that cache.

pub mod http; // owner: core-C
pub mod local; // owner: core-B
pub mod state; // owner: core-A  (readiness check of a local mirror folder)

use crate::progress::{CancelToken, Report};
use crate::Result;
use std::path::Path;

/// The installer's view of a mirror (SPEC-A 6.1). All methods are blocking and thread-safe.
pub trait MirrorSource: Send + Sync {
    /// Web: download/verify everything into the cache. Local: no-op.
    fn prepare(&self, report: Report, cancel: &CancelToken) -> Result<()>;
    /// Write the block whose SHA-1 (lower hex) is `hash_hex` to `path` (creating parent dirs, overwriting).
    fn write_block_to_file(&self, hash_hex: &str, path: &Path) -> Result<()>;
    /// `name` = "Patch.index" or "Bootstrap.index": read `<root>/16042/<name>.bin` (20 raw bytes = SHA-1),
    /// write that block to `out`.
    fn write_named_index(&self, name: &str, out: &Path) -> Result<()>;
    /// Copy `<root>/Wildstar.exe` to `out` if it exists; otherwise return Ok(false) (caller warns loudly).
    fn write_launcher_exe(&self, out: &Path) -> Result<bool>;
    /// Does `<root>/layouts/<module>.layout` exist?
    fn has_layout(&self, module: &str) -> bool;
    /// Rebuild `<module>.archive` at `out` from its layout.
    fn assemble_archive(&self, module: &str, out: &Path, cancel: &CancelToken) -> Result<()>;
    /// The size in bytes the layout of `module` says the finished archive has (its header `total_size`), or
    /// `None` if there is no layout or the source cannot tell. The installer's final check compares each
    /// archive's length with it. A source that wraps another one must forward this call.
    fn layout_total_size(&self, _module: &str) -> Option<u64> {
        None
    }
}
