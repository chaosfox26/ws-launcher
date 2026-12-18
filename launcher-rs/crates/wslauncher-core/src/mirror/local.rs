//! `LocalMirrorSource`: a mirror folder on disk (SPEC-A 7.1 to 7.6).
//!
//! ```text
//! <root>/blocks.pack          concatenated blocks (read with positioned reads, read only)
//! <root>/blocks.idx           i32 count, then 32-byte entries: sha1[20], offset i64, size i32
//! <root>/16042/<hex>.bin      optional loose copy of one block (fallback when the pack lacks the hash)
//! <root>/16042/<Name>.bin     named pointer: exactly 20 raw bytes = SHA-1 of the block it names
//! <root>/layouts/<M>.layout   archive recipes
//! <root>/Wildstar.exe         optional launcher exe
//! ```
//!
//! The mirror folder is only ever read. Block bytes are copied from the pack into the destination file with
//! positioned reads through a small bounded buffer: nothing buffers a whole block, and a read fault (a USB
//! drive reset, a dropped network share, a truncated pack) is an error that names `blocks.pack` instead of
//! a SIGBUS that kills the program, which is what reading through a memory map would give.

use super::MirrorSource;
use crate::archive::{hex, parse_hash_hex};
use crate::layout::{self, BlockProvider};
use crate::progress::{CancelToken, Report};
use crate::{Error, Result};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Mirror generation folder (`16042`).
pub const GENERATION: &str = "16042";
const IDX_ENTRY: usize = 32;

/// Size of the buffer a block is copied through (never the whole block).
const COPY_CHUNK: usize = 1024 * 1024;

/// `blocks.pack`, opened read only and read with positioned reads.
struct Pack {
    file: File,
}

impl Pack {
    /// Read exactly `buf.len()` bytes at `offset`. A short read means the pack lost its tail.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            match read_at(&self.file, &mut buf[done..], offset + done as u64) {
                Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Hand `size` bytes starting at `offset` to `sink`, one bounded chunk at a time. A read fault is an
    /// error that names `blocks.pack`; an error from `sink` is passed on unchanged.
    fn copy_range(
        &self,
        offset: u64,
        size: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut buf = vec![0u8; size.min(COPY_CHUNK as u64) as usize];
        let mut done: u64 = 0;
        while done < size {
            let n = (size - done).min(COPY_CHUNK as u64) as usize;
            let at = offset + done;
            self.read_exact_at(&mut buf[..n], at).map_err(|e| {
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    Error::msg(format!(
                        "blocks.pack ended early: it has no data at offset {at}. The mirror drive may have been disconnected, or the file is damaged or incomplete."
                    ))
                } else {
                    Error::msg(format!(
                        "Could not read blocks.pack at offset {at}: {e}. The mirror drive may have been disconnected or may have a fault."
                    ))
                }
            })?;
            sink(&buf[..n])?;
            done += n as u64;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, offset)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, offset)
}

pub struct LocalMirrorSource {
    root: PathBuf,
    gen: String,
    /// hash -> (offset, size) inside the pack. Empty when there is no pack.
    index: HashMap<[u8; 20], (u64, u32)>,
    pack: Option<Pack>,
}

impl LocalMirrorSource {
    /// Open a mirror folder with the default generation `16042`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::open_generation(root, GENERATION)
    }

    pub fn open_generation(root: impl AsRef<Path>, gen: &str) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(Error::msg(format!(
                "Mirror folder {} does not exist.",
                root.display()
            )));
        }
        if gen.is_empty() || gen.contains(['/', '\\', '\0']) || gen == ".." || gen == "." {
            return Err(Error::msg("Bad mirror generation name."));
        }
        let pack_path = root.join("blocks.pack");
        let idx_path = root.join("blocks.idx");
        let mut index = HashMap::new();
        let mut pack = None;
        if pack_path.is_file() && idx_path.is_file() {
            let file = File::open(&pack_path)
                .map_err(|e| Error::msg(format!("Could not open {}: {e}", pack_path.display())))?;
            let len = file
                .metadata()
                .map_err(|e| Error::msg(format!("Could not read {}: {e}", pack_path.display())))?
                .len();
            let idx = std::fs::read(&idx_path)
                .map_err(|e| Error::msg(format!("Could not read {}: {e}", idx_path.display())))?;
            index = parse_blocks_idx(&idx, len)?;
            pack = Some(Pack { file });
        }
        Ok(LocalMirrorSource {
            root,
            gen: gen.to_string(),
            index,
            pack,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Number of blocks in `blocks.idx` (0 when there is no pack).
    pub fn block_count(&self) -> usize {
        self.index.len()
    }

    /// True if `blocks.pack` and `blocks.idx` were both present.
    pub fn has_pack(&self) -> bool {
        self.pack.is_some()
    }

    fn loose_path(&self, hash: &[u8; 20]) -> PathBuf {
        self.root.join(&self.gen).join(format!("{}.bin", hex(hash)))
    }

    /// Where the block lies inside the pack (`offset`, `size`), if the pack has it.
    fn pack_range(&self, hash: &[u8; 20]) -> Option<(&Pack, u64, u64)> {
        let (off, size) = *self.index.get(hash)?;
        // Offsets were validated against the pack length in `parse_blocks_idx`.
        Some((self.pack.as_ref()?, off, size as u64))
    }

    fn not_found(&self, hash: &[u8; 20]) -> Error {
        let h = hex(hash);
        if self.pack.is_none() && self.root.join("blocks.pack").is_file() {
            return Error::msg(format!(
                "Block {h} is not in the mirror: blocks.idx is missing, so blocks.pack was not used, and there is no {}/{h}.bin.",
                self.gen
            ));
        }
        Error::msg(format!(
            "Block {h} is not in the mirror (not in blocks.pack and no {}/{h}.bin).",
            self.gen
        ))
    }

    /// Read a whole named pointer file (`<gen>/<name>.bin`) and return the hash it holds.
    fn read_pointer(&self, name: &str) -> Result<[u8; 20]> {
        check_file_name(name)?;
        let p = self.root.join(&self.gen).join(format!("{name}.bin"));
        let data = std::fs::read(&p)
            .map_err(|e| Error::msg(format!("Could not read {}: {e}", p.display())))?;
        if data.len() != 20 {
            return Err(Error::msg(format!(
                "{} is {} bytes; a pointer file must be exactly 20 bytes.",
                p.display(),
                data.len()
            )));
        }
        let mut h = [0u8; 20];
        h.copy_from_slice(&data);
        Ok(h)
    }

    fn write_block(&self, hash: &[u8; 20], path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::msg(format!("Could not create {}: {e}", parent.display())))?;
        }
        if let Some((pack, offset, size)) = self.pack_range(hash) {
            let mut f = create_for_write(path)?;
            return pack.copy_range(offset, size, &mut |chunk| {
                f.write_all(chunk)
                    .map_err(|e| Error::msg(format!("Could not write {}: {e}", path.display())))
            });
        }
        let loose = self.loose_path(hash);
        match copy_file_contents(&loose, path) {
            Err(CopyError::SourceMissing) => Err(self.not_found(hash)),
            Err(CopyError::Other(e)) => Err(e),
            Ok(()) => Ok(()),
        }
    }
}

/// Why [`copy_file_contents`] failed.
enum CopyError {
    /// The source file does not exist.
    SourceMissing,
    Other(Error),
}

/// Copy the bytes of `src` to `dst` with `File::create` + `io::copy`. Unlike `std::fs::copy` this does not
/// copy permission bits (a read-only source must not make a read-only game file, and a drive that cannot
/// store modes must not refuse the copy). An existing read-only `dst` is made writable first. If `src` and
/// `dst` are the same file nothing is done: `File::create` would empty it.
fn copy_file_contents(src: &Path, dst: &Path) -> std::result::Result<(), CopyError> {
    let mut from = match File::open(src) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(CopyError::SourceMissing),
        Err(e) => {
            return Err(CopyError::Other(Error::msg(format!(
                "Could not open {}: {e}",
                src.display()
            ))))
        }
    };
    if same_file(src, dst) {
        return Ok(());
    }
    let mut to = create_for_write(dst).map_err(CopyError::Other)?;
    std::io::copy(&mut from, &mut to).map_err(|e| {
        CopyError::Other(Error::msg(format!(
            "Could not copy {} to {}: {e}",
            src.display(),
            dst.display()
        )))
    })?;
    Ok(())
}

/// Create or truncate a game file. If the file exists and is read-only (an old install copied the mirror's
/// read-only mode), clear that first. A refused mode change is ignored: on a FAT or exFAT drive the player
/// does not own, every chmod is refused, and the create below then gives the real answer.
fn create_for_write(path: &Path) -> Result<File> {
    match File::create(path) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.is_file() && meta.permissions().readonly() {
                    let _ = clear_readonly(path, &meta);
                    return File::create(path).map_err(|e| {
                        Error::msg(format!("Could not create {}: {e}", path.display()))
                    });
                }
            }
            Err(Error::msg(format!(
                "Could not create {}: {e}",
                path.display()
            )))
        }
        Err(e) => Err(Error::msg(format!(
            "Could not create {}: {e}",
            path.display()
        ))),
    }
}

#[cfg(unix)]
fn clear_readonly(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut p = meta.permissions();
    p.set_mode(p.mode() | 0o200); // the owner may write; nobody else gains anything
    std::fs::set_permissions(path, p)
}

// Windows has one read-only attribute and no "world writable" mode, so the lint's warning does not apply.
#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    let mut p = meta.permissions();
    p.set_readonly(false);
    std::fs::set_permissions(path, p)
}

/// Are `a` and `b` the same file (same device and inode, or the same real path, symlinks followed)?
/// False when either does not exist.
fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if ma.dev() == mb.dev() && ma.ino() == mb.ino() {
            return true;
        }
    }
    let _ = (&ma, &mb);
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

impl BlockProvider for LocalMirrorSource {
    fn copy_block_prefix(&self, hash: &[u8; 20], size: u64, out: &mut dyn Write) -> Result<()> {
        if let Some((pack, offset, have)) = self.pack_range(hash) {
            if have < size {
                return Err(Error::msg(format!(
                    "Block {} is {have} bytes but the layout needs {size}.",
                    hex(hash)
                )));
            }
            return pack.copy_range(offset, size, &mut |chunk| {
                out.write_all(chunk).map_err(Error::from)
            });
        }
        let loose = self.loose_path(hash);
        let f = match File::open(&loose) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(self.not_found(hash)),
            Err(e) => {
                return Err(Error::msg(format!(
                    "Could not open {}: {e}",
                    loose.display()
                )))
            }
        };
        let len = f
            .metadata()
            .map_err(|e| Error::msg(format!("Could not read {}: {e}", loose.display())))?
            .len();
        if len < size {
            return Err(Error::msg(format!(
                "Block {} is {len} bytes but the layout needs {size}.",
                hex(hash)
            )));
        }
        let copied = std::io::copy(&mut f.take(size), out).map_err(|e| {
            Error::msg(format!(
                "Could not copy block {} from {} into the archive: {e}",
                hex(hash),
                loose.display()
            ))
        })?;
        if copied != size {
            return Err(Error::msg(format!("Block {} ended early.", hex(hash))));
        }
        Ok(())
    }
}

impl MirrorSource for LocalMirrorSource {
    fn prepare(&self, _report: Report, _cancel: &CancelToken) -> Result<()> {
        Ok(())
    }

    fn write_block_to_file(&self, hash_hex: &str, path: &Path) -> Result<()> {
        let hash = parse_hash_hex(hash_hex).ok_or_else(|| {
            Error::msg(format!("{hash_hex:?} is not a block hash (40 hex digits)."))
        })?;
        self.write_block(&hash, path)
    }

    fn write_named_index(&self, name: &str, out: &Path) -> Result<()> {
        let hash = self.read_pointer(name)?;
        self.write_block(&hash, out)
    }

    fn write_launcher_exe(&self, out: &Path) -> Result<bool> {
        let src = self.root.join("Wildstar.exe");
        if !src.is_file() {
            return Ok(false);
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::msg(format!("Could not create {}: {e}", parent.display())))?;
        }
        match copy_file_contents(&src, out) {
            Ok(()) => Ok(true),
            // The file vanished between the check above and the copy.
            Err(CopyError::SourceMissing) => Ok(false),
            Err(CopyError::Other(e)) => Err(e),
        }
    }

    fn has_layout(&self, module: &str) -> bool {
        check_file_name(module).is_ok() && self.layout_path(module).is_file()
    }

    fn assemble_archive(&self, module: &str, out: &Path, cancel: &CancelToken) -> Result<()> {
        check_file_name(module)?;
        let lp = self.layout_path(module);
        let data = std::fs::read(&lp)
            .map_err(|e| Error::msg(format!("Could not read {}: {e}", lp.display())))?;
        // Every failure names what was being built and where, so "No space left on device" reaches the
        // player as a message about this archive and this folder.
        layout::assemble(&data, self, out, cancel).map_err(|e| match e {
            Error::Cancelled => Error::Cancelled,
            other => Error::msg(format!(
                "Could not build {} from layouts/{module}.layout: {other}",
                out.display()
            )),
        })?;
        Ok(())
    }

    fn layout_total_size(&self, module: &str) -> Option<u64> {
        check_file_name(module).ok()?;
        // Only the 16-byte header is needed, not the whole recipe.
        let mut head = [0u8; 16];
        File::open(self.layout_path(module))
            .and_then(|mut f| f.read_exact(&mut head))
            .ok()?;
        layout::parse_header(&head).ok().map(|h| h.total_size)
    }
}

impl LocalMirrorSource {
    fn layout_path(&self, module: &str) -> PathBuf {
        self.root.join("layouts").join(format!("{module}.layout"))
    }
}

/// A single plain file name: not empty, no separators, no NUL, not `.` or `..`.
fn check_file_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(Error::msg(format!("{name:?} is not a plain file name.")));
    }
    Ok(())
}

/// Parse `blocks.idx` (SPEC-A 7.2), validating the length and that every block lies inside the pack.
/// A hash that appears twice keeps the later entry, as in the C#.
fn parse_blocks_idx(idx: &[u8], pack_len: u64) -> Result<HashMap<[u8; 20], (u64, u32)>> {
    if idx.len() < 4 {
        return Err(Error::msg("blocks.idx is too short."));
    }
    let count = i32::from_le_bytes([idx[0], idx[1], idx[2], idx[3]]);
    if count < 0 {
        return Err(Error::msg("blocks.idx has a negative block count."));
    }
    let count = count as usize;
    let need = count
        .checked_mul(IDX_ENTRY)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| Error::msg("blocks.idx is too large."))?;
    if idx.len() < need {
        return Err(Error::msg(format!(
            "blocks.idx is {} bytes but its {count} entries need {need}.",
            idx.len()
        )));
    }
    let mut map = HashMap::with_capacity(count);
    for k in 0..count {
        let e = &idx[4 + k * IDX_ENTRY..4 + (k + 1) * IDX_ENTRY];
        let mut hash = [0u8; 20];
        hash.copy_from_slice(&e[..20]);
        let mut o = [0u8; 8];
        o.copy_from_slice(&e[20..28]);
        let offset = i64::from_le_bytes(o);
        let size = i32::from_le_bytes([e[28], e[29], e[30], e[31]]);
        if offset < 0 || size < 0 {
            return Err(Error::msg(format!(
                "blocks.idx entry {k} has a negative offset or size."
            )));
        }
        (offset as u64)
            .checked_add(size as u64)
            .filter(|&end| end <= pack_len)
            .ok_or_else(|| {
                Error::msg(format!(
                    "blocks.idx entry {k} ({}) lies outside blocks.pack.",
                    hex(&hash)
                ))
            })?;
        map.insert(hash, (offset as u64, size as u32));
    }
    Ok(map)
}

/// Deterministic synthetic mirror folders for tests (this crate's and, with the `testutil` cargo feature,
/// other crates').
#[cfg(any(test, feature = "testutil"))]
pub mod testutil {
    use super::*;
    use crate::archive::testutil::IndexBuilder;
    use crate::archive::unix_to_filetime;
    use crate::layout::testutil::LayoutBuilder;
    use sha1::{Digest, Sha1};
    use std::collections::BTreeMap;

    pub fn sha1_of(data: &[u8]) -> [u8; 20] {
        let d = Sha1::digest(data);
        let mut out = [0u8; 20];
        out.copy_from_slice(&d);
        out
    }

    /// Deterministic pseudo-random bytes derived from a label.
    pub fn bytes_for(label: &str, len: usize) -> Vec<u8> {
        let mut s = u64::from_le_bytes(sha1_of(label.as_bytes())[..8].try_into().unwrap()) | 1;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect()
    }

    /// Where the blocks of the synthetic mirror live.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PackMode {
        /// `blocks.pack` + `blocks.idx` only.
        PackOnly,
        /// No pack: every block is a loose `16042/<hex>.bin`.
        LooseOnly,
        /// Alternate blocks (by hash order) in the pack and as loose files.
        Mixed,
    }

    #[derive(Clone, Debug)]
    pub struct MirrorOptions {
        pub pack_mode: PackMode,
        /// Write `ClientDataDE.layout` and `ClientDataFR.layout` (the real local mirror lacks them).
        pub de_fr_layouts: bool,
        /// Write `<root>/Wildstar.exe`.
        pub wildstar_exe: bool,
        /// Name the client binaries `WildStar64.exe` / `WildStar32.exe`; false names them `Engine64.exe` /
        /// `Engine32.exe` so the installed folder holds no client.
        pub client_binaries: bool,
    }

    impl Default for MirrorOptions {
        fn default() -> Self {
            MirrorOptions {
                pack_mode: PackMode::PackOnly,
                de_fr_layouts: true,
                wildstar_exe: true,
                client_binaries: true,
            }
        }
    }

    /// A file the install is expected to produce.
    #[derive(Clone, Debug)]
    pub struct ExpectedFile {
        /// Relative to the game directory, `/` separated.
        pub rel_path: String,
        pub bytes: Vec<u8>,
        /// Index FILETIME for files that must carry it; `None` for install-time files (archives, Patch.index ...).
        pub filetime: Option<i64>,
    }

    impl ExpectedFile {
        pub fn unix_time(&self) -> Option<(i64, u32)> {
            self.filetime
                .map(|ft| crate::archive::filetime_to_unix(ft).unwrap())
        }
    }

    /// What `build_mirror` made.
    pub struct SyntheticMirror {
        pub root: PathBuf,
        pub patch_index: Vec<u8>,
        pub bootstrap_index: Vec<u8>,
        /// The 6 + 2 child `.index` files (carry the index time).
        pub child_indexes: Vec<ExpectedFile>,
        /// Loose files of Client64, Client and Launcher (carry the index time).
        pub loose: Vec<ExpectedFile>,
        /// Archives that the layouts present in the mirror rebuild.
        pub archives: Vec<ExpectedFile>,
        /// Modules whose layout was NOT written.
        pub missing_layouts: Vec<String>,
        pub wildstar_exe: Option<Vec<u8>>,
    }

    impl SyntheticMirror {
        pub fn all_expected(&self) -> impl Iterator<Item = &ExpectedFile> {
            self.child_indexes
                .iter()
                .chain(self.loose.iter())
                .chain(self.archives.iter())
        }
    }

    fn ft(secs: i64, nanos: u32) -> i64 {
        unix_to_filetime(secs, nanos)
    }

    /// Build a small mirror in `root` (which must exist). Fully deterministic.
    pub fn build_mirror(root: &Path, opts: &MirrorOptions) -> std::io::Result<SyntheticMirror> {
        // content-addressed block store
        let mut store: BTreeMap<[u8; 20], Vec<u8>> = BTreeMap::new();
        let mut put = |data: Vec<u8>| -> [u8; 20] {
            let h = sha1_of(&data);
            store.insert(h, data);
            h
        };

        // Loose modules: (module, [(path, len)])
        let (exe64, exe32) = if opts.client_binaries {
            ("WildStar64.exe", "WildStar32.exe")
        } else {
            ("Engine64.exe", "Engine32.exe")
        };
        let modules: [(&str, Vec<(&str, usize)>); 3] = [
            (
                "Client64",
                vec![
                    (exe64, 3000),
                    ("Support/engine64.dll", 700),
                    ("Support/data/tables.bin", 129),
                ],
            ),
            ("Client", vec![(exe32, 2500), ("Support/engine32.dll", 640)]),
            (
                "Launcher",
                vec![
                    ("Launcher.exe", 1500),
                    ("locales/en-US.pak", 333),
                    ("locales/de.pak", 1),
                ],
            ),
        ];
        let mut loose = Vec::new();
        let mut child_indexes = Vec::new();
        let mut module_index_hash: BTreeMap<String, ([u8; 20], Vec<u8>, i64)> = BTreeMap::new();
        let mut n: i64 = 0;
        for (m, files) in &modules {
            let mut ib = IndexBuilder::new();
            for (p, len) in files {
                let content = bytes_for(&format!("{m}/{p}"), *len);
                let h = put(content.clone());
                n += 1;
                // multiples of 100 ns, never zero, so exact sub-second times are exercised
                let t = ft(1_537_226_000 + n * 7, 151_999_900 + (n as u32) * 100);
                ib = ib.loose(p, t, content.len() as i64, h);
                loose.push(ExpectedFile {
                    rel_path: format!("{m}/{p}"),
                    bytes: content,
                    filetime: Some(t),
                });
            }
            let idx = ib.build();
            let idx_time = ft(1_537_225_663 + n, 300_000_000);
            module_index_hash.insert(m.to_string(), (put(idx.clone()), idx, idx_time));
        }
        // ClientData* indexes (never parsed by the installer): small real-looking indexes with LZMA flags
        for (k, m) in [
            "ClientData",
            "ClientDataEN",
            "ClientDataDE",
            "ClientDataFR",
            "LauncherData",
        ]
        .iter()
        .enumerate()
        {
            let h = put(bytes_for(&format!("{m}/payload"), 90 + k));
            let idx = IndexBuilder::new()
                .file("Sounds/a.snd", 5, ft(1_537_225_000, 0), 4000, 900, h)
                .file("b.bin", 1, ft(1_537_225_001, 100), 90, 90, h)
                .build();
            let t = ft(1_537_225_233 + k as i64 * 11, 100_000 * (k as u32 + 1));
            module_index_hash.insert(m.to_string(), (put(idx.clone()), idx, t));
        }
        // Patch.index and Bootstrap.index
        let patch_children = [
            "Client",
            "Client64",
            "ClientData",
            "ClientDataDE",
            "ClientDataEN",
            "ClientDataFR",
        ];
        let boot_children = ["Launcher", "LauncherData"];
        let mut patch = IndexBuilder::new();
        for m in patch_children {
            let (h, bytes, t) = &module_index_hash[m];
            patch = patch.loose(&format!("{m}.index"), *t, bytes.len() as i64, *h);
            child_indexes.push(ExpectedFile {
                rel_path: format!("Patch/{m}.index"),
                bytes: bytes.clone(),
                filetime: Some(*t),
            });
        }
        let mut boot = IndexBuilder::new();
        for m in boot_children {
            let (h, bytes, t) = &module_index_hash[m];
            boot = boot.loose(&format!("{m}.index"), *t, bytes.len() as i64, *h);
            child_indexes.push(ExpectedFile {
                rel_path: format!("Bootstrap/{m}.index"),
                bytes: bytes.clone(),
                filetime: Some(*t),
            });
        }
        let patch_index = patch.build();
        let bootstrap_index = boot.build();
        let patch_hash = put(patch_index.clone());
        let boot_hash = put(bootstrap_index.clone());

        // Archives: a literal header, three block prefixes and a literal tail.
        let mut archives = Vec::new();
        let mut missing_layouts = Vec::new();
        let mut layouts: Vec<(String, Vec<u8>)> = Vec::new();
        for (k, (m, folder)) in [
            ("ClientData", "Patch"),
            ("ClientDataEN", "Patch"),
            ("ClientDataDE", "Patch"),
            ("ClientDataFR", "Patch"),
            ("LauncherData", "Bootstrap"),
        ]
        .iter()
        .enumerate()
        {
            let mut lb = LayoutBuilder::new();
            let mut expect = Vec::new();
            let head = bytes_for(&format!("{m}/head"), 40 + k);
            lb = lb.literal(&head);
            expect.extend_from_slice(&head);
            for j in 0..3usize {
                let blk = bytes_for(&format!("{m}/block{j}"), 200 + 61 * j + k);
                let h = put(blk.clone());
                let take = if j == 1 { blk.len() - 7 } else { blk.len() }; // one block used as a prefix
                lb = lb.block(h, take as u32);
                expect.extend_from_slice(&blk[..take]);
                let lit = bytes_for(&format!("{m}/lit{j}"), 5 + j);
                lb = lb.literal(&lit);
                expect.extend_from_slice(&lit);
            }
            let is_de_fr = *m == "ClientDataDE" || *m == "ClientDataFR";
            if is_de_fr && !opts.de_fr_layouts {
                missing_layouts.push(m.to_string());
                continue;
            }
            layouts.push((m.to_string(), lb.build()));
            archives.push(ExpectedFile {
                rel_path: format!("{folder}/{m}.archive"),
                bytes: expect,
                filetime: None,
            });
        }

        // ---- write the folder ----
        let gen_dir = root.join(GENERATION);
        std::fs::create_dir_all(&gen_dir)?;
        std::fs::create_dir_all(root.join("layouts"))?;
        std::fs::write(gen_dir.join("Patch.index.bin"), patch_hash)?;
        std::fs::write(gen_dir.join("Bootstrap.index.bin"), boot_hash)?;
        std::fs::write(root.join("version.txt"), b"16042\n")?;
        for (m, l) in &layouts {
            std::fs::write(root.join("layouts").join(format!("{m}.layout")), l)?;
        }
        let mut in_pack: Vec<([u8; 20], Vec<u8>)> = Vec::new();
        for (i, (h, data)) in store.into_iter().enumerate() {
            match opts.pack_mode {
                PackMode::PackOnly => in_pack.push((h, data)),
                PackMode::LooseOnly => {
                    std::fs::write(gen_dir.join(format!("{}.bin", hex(&h))), data)?
                }
                PackMode::Mixed => {
                    if i % 2 == 0 {
                        in_pack.push((h, data));
                    } else {
                        std::fs::write(gen_dir.join(format!("{}.bin", hex(&h))), data)?;
                    }
                }
            }
        }
        if opts.pack_mode != PackMode::LooseOnly {
            let mut pack = Vec::new();
            let mut idx = Vec::new();
            idx.extend_from_slice(&(in_pack.len() as i32).to_le_bytes());
            for (h, data) in &in_pack {
                while !pack.len().is_multiple_of(8) {
                    pack.push(0);
                }
                idx.extend_from_slice(h);
                idx.extend_from_slice(&(pack.len() as i64).to_le_bytes());
                idx.extend_from_slice(&(data.len() as i32).to_le_bytes());
                pack.extend_from_slice(data);
            }
            pack.push(0); // trailing alignment byte, like the real pack
            std::fs::write(root.join("blocks.pack"), pack)?;
            std::fs::write(root.join("blocks.idx"), idx)?;
        }
        let wildstar_exe = if opts.wildstar_exe {
            let b = bytes_for("Wildstar.exe", 4096);
            std::fs::write(root.join("Wildstar.exe"), &b)?;
            Some(b)
        } else {
            None
        };

        Ok(SyntheticMirror {
            root: root.to_path_buf(),
            patch_index,
            bootstrap_index,
            child_indexes,
            loose,
            archives,
            missing_layouts,
            wildstar_exe,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    fn mk(opts: &MirrorOptions) -> (tempfile::TempDir, SyntheticMirror) {
        let dir = tempfile::tempdir().unwrap();
        let m = build_mirror(dir.path(), opts).unwrap();
        (dir, m)
    }

    #[test]
    fn mirror_builder_is_deterministic() {
        let (_d1, a) = mk(&MirrorOptions::default());
        let (_d2, b) = mk(&MirrorOptions::default());
        assert_eq!(a.patch_index, b.patch_index);
        assert_eq!(a.loose.len(), 8);
        assert_eq!(a.child_indexes.len(), 8);
        assert_eq!(a.archives.len(), 5);
        for (x, y) in a.all_expected().zip(b.all_expected()) {
            assert_eq!(
                (&x.rel_path, &x.bytes, x.filetime),
                (&y.rel_path, &y.bytes, y.filetime)
            );
        }
        let r1 = std::fs::read(_d1.path().join("blocks.pack")).unwrap();
        let r2 = std::fs::read(_d2.path().join("blocks.pack")).unwrap();
        assert_eq!(r1, r2);
    }

    #[test]
    fn writes_blocks_from_the_pack() {
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        assert!(src.has_pack());
        assert!(src.block_count() > 20);
        let out = tempfile::tempdir().unwrap();
        for f in &m.loose {
            let h = hex(&sha1_of(&f.bytes));
            let p = out.path().join("deep/er").join(&f.rel_path);
            src.write_block_to_file(&h, &p).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), f.bytes, "{}", f.rel_path);
            // overwrite works
            src.write_block_to_file(&h, &p).unwrap();
        }
    }

    #[test]
    fn loose_only_and_mixed_modes_resolve_blocks() {
        for mode in [PackMode::LooseOnly, PackMode::Mixed] {
            let (d, m) = mk(&MirrorOptions {
                pack_mode: mode,
                ..Default::default()
            });
            let src = LocalMirrorSource::open(d.path()).unwrap();
            assert_eq!(src.has_pack(), mode == PackMode::Mixed);
            let out = tempfile::tempdir().unwrap();
            for f in &m.loose {
                let p = out.path().join(&f.rel_path);
                src.write_block_to_file(&hex(&sha1_of(&f.bytes)), &p)
                    .unwrap();
                assert_eq!(std::fs::read(&p).unwrap(), f.bytes);
            }
            let cancel = CancelToken::new();
            for a in &m.archives {
                let module = a
                    .rel_path
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".archive");
                let p = out.path().join(&a.rel_path);
                src.assemble_archive(module, &p, &cancel).unwrap();
                assert_eq!(std::fs::read(&p).unwrap(), a.bytes, "{mode:?} {module}");
            }
        }
    }

    #[test]
    fn named_index_pointers() {
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        src.write_named_index("Patch.index", &out.path().join("Patch/Patch.index"))
            .unwrap();
        src.write_named_index(
            "Bootstrap.index",
            &out.path().join("Bootstrap/Bootstrap.index"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(out.path().join("Patch/Patch.index")).unwrap(),
            m.patch_index
        );
        assert_eq!(
            std::fs::read(out.path().join("Bootstrap/Bootstrap.index")).unwrap(),
            m.bootstrap_index
        );
        // missing pointer
        assert!(src
            .write_named_index("Nope.index", &out.path().join("x"))
            .is_err());
        // path traversal in the name is refused
        for bad in ["../blocks", "a/b", "", "..", "a\\b"] {
            assert!(
                src.write_named_index(bad, &out.path().join("x")).is_err(),
                "{bad:?}"
            );
        }
        // pointer of the wrong length
        std::fs::write(d.path().join("16042/Short.index.bin"), [1u8; 19]).unwrap();
        let e = src
            .write_named_index("Short.index", &out.path().join("x"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("exactly 20 bytes"), "{e}");
        std::fs::write(d.path().join("16042/Long.index.bin"), [1u8; 21]).unwrap();
        assert!(src
            .write_named_index("Long.index", &out.path().join("x"))
            .is_err());
        // pointer to a block that does not exist
        std::fs::write(d.path().join("16042/Ghost.index.bin"), [0xeeu8; 20]).unwrap();
        let e = src
            .write_named_index("Ghost.index", &out.path().join("x"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in the mirror"), "{e}");
    }

    #[test]
    fn bad_hashes_are_refused_before_touching_the_disk() {
        let (d, _m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        for bad in [
            "",
            "zz",
            "../../etc/passwd",
            &"g".repeat(40),
            &"a".repeat(39),
            &"a".repeat(41),
        ] {
            assert!(
                src.write_block_to_file(bad, &out.path().join("o")).is_err(),
                "{bad:?}"
            );
        }
        assert!(!out.path().join("o").exists());
        let e = src
            .write_block_to_file(&"ab".repeat(20), &out.path().join("o"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in the mirror"), "{e}");
    }

    #[test]
    fn block_not_found_says_when_the_pack_was_skipped_for_a_missing_idx() {
        let (d, _m) = mk(&MirrorOptions::default());
        let hash_hex = "ab".repeat(20);
        let out = tempfile::tempdir().unwrap();
        // Normal case: the pack is in use, so the message still names the pack.
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let e = src
            .write_block_to_file(&hash_hex, &out.path().join("o"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in blocks.pack"), "{e}");
        assert!(!e.contains("blocks.idx is missing"), "{e}");
        // blocks.pack is there but blocks.idx is not: the pack is not used, and the message says so.
        std::fs::remove_file(d.path().join("blocks.idx")).unwrap();
        let src = LocalMirrorSource::open(d.path()).unwrap();
        assert!(!src.has_pack());
        let e = src
            .write_block_to_file(&hash_hex, &out.path().join("o"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("blocks.idx is missing"), "{e}");
        assert!(e.contains("blocks.pack was not used"), "{e}");
        assert!(!out.path().join("o").exists());
    }

    #[test]
    fn wildstar_exe_copy_and_absence() {
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(src
            .write_launcher_exe(&out.path().join("g/Wildstar.exe"))
            .unwrap());
        assert_eq!(
            std::fs::read(out.path().join("g/Wildstar.exe")).unwrap(),
            m.wildstar_exe.unwrap()
        );
        let (d, _m) = mk(&MirrorOptions {
            wildstar_exe: false,
            ..Default::default()
        });
        let src = LocalMirrorSource::open(d.path()).unwrap();
        assert!(!src
            .write_launcher_exe(&out.path().join("none.exe"))
            .unwrap());
        assert!(!out.path().join("none.exe").exists());
    }

    #[test]
    fn has_layout_and_missing_layouts() {
        let (d, m) = mk(&MirrorOptions {
            de_fr_layouts: false,
            ..Default::default()
        });
        assert_eq!(m.missing_layouts, ["ClientDataDE", "ClientDataFR"]);
        let src = LocalMirrorSource::open(d.path()).unwrap();
        assert!(src.has_layout("ClientData"));
        assert!(src.has_layout("LauncherData"));
        assert!(!src.has_layout("ClientDataDE"));
        assert!(!src.has_layout("../blocks"));
        assert!(!src.has_layout(""));
        let e = src
            .assemble_archive("ClientDataDE", &d.path().join("x"), &CancelToken::new())
            .unwrap_err();
        assert!(e.to_string().contains("ClientDataDE.layout"));
        assert!(src
            .assemble_archive("../x", &d.path().join("x"), &CancelToken::new())
            .is_err());
    }

    #[test]
    fn assemble_respects_cancel_and_reports_layout_errors() {
        let (d, _m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let tok = CancelToken::new();
        tok.cancel();
        let e = src
            .assemble_archive("ClientData", &out.path().join("a"), &tok)
            .unwrap_err();
        assert!(e.is_cancelled());
        // a layout whose header lies about the size
        let mut l = std::fs::read(d.path().join("layouts/ClientData.layout")).unwrap();
        l[4] ^= 1;
        std::fs::write(d.path().join("layouts/Broken.layout"), l).unwrap();
        let e = src
            .assemble_archive("Broken", &out.path().join("b"), &CancelToken::new())
            .unwrap_err();
        // Net-5: the message names the action, the archive being built and the layout it came from.
        let text = e.to_string();
        assert!(text.starts_with("Could not build "), "{text}");
        assert!(
            text.contains(out.path().join("b").to_str().unwrap()),
            "{text}"
        );
        assert!(text.contains("layouts/Broken.layout"), "{text}");
        assert!(text.contains("the layout says 835"), "{text}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_while_building_an_archive_names_the_archive_and_the_cause() {
        // /dev/full accepts the open and fails every write with "No space left on device".
        if !Path::new("/dev/full").exists() {
            return;
        }
        let (d, _m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let e = src
            .assemble_archive("ClientData", Path::new("/dev/full"), &CancelToken::new())
            .unwrap_err();
        let text = e.to_string();
        assert!(
            text.starts_with("Could not build /dev/full from layouts/ClientData.layout"),
            "{text}"
        );
        assert!(text.to_lowercase().contains("no space left"), "{text}");
    }

    #[test]
    fn missing_folder_and_no_pack() {
        assert!(LocalMirrorSource::open("/definitely/not/here").is_err());
        let d = tempfile::tempdir().unwrap();
        let src = LocalMirrorSource::open(d.path()).unwrap();
        assert!(!src.has_pack());
        assert_eq!(src.block_count(), 0);
        // pack without idx = no pack map
        std::fs::write(d.path().join("blocks.pack"), [0u8; 16]).unwrap();
        assert!(!LocalMirrorSource::open(d.path()).unwrap().has_pack());
        assert!(LocalMirrorSource::open_generation(d.path(), "../x").is_err());
    }

    fn idx_bytes(entries: &[([u8; 20], i64, i32)], count: i32) -> Vec<u8> {
        let mut v = count.to_le_bytes().to_vec();
        for (h, o, s) in entries {
            v.extend_from_slice(h);
            v.extend_from_slice(&o.to_le_bytes());
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn blocks_idx_validation() {
        let h = [1u8; 20];
        // ok
        let m = parse_blocks_idx(&idx_bytes(&[(h, 8, 8)], 1), 16).unwrap();
        assert_eq!(m[&h], (8, 8));
        // zero entries
        assert!(parse_blocks_idx(&idx_bytes(&[], 0), 0).unwrap().is_empty());
        // too short for the header / the count
        assert!(parse_blocks_idx(&[1, 0], 0).is_err());
        assert!(parse_blocks_idx(&idx_bytes(&[(h, 0, 1)], 2), 100).is_err());
        assert!(parse_blocks_idx(&idx_bytes(&[], i32::MAX), 100).is_err());
        // negative count / offset / size
        assert!(parse_blocks_idx(&idx_bytes(&[], -1), 100).is_err());
        assert!(parse_blocks_idx(&idx_bytes(&[(h, -1, 1)], 1), 100).is_err());
        assert!(parse_blocks_idx(&idx_bytes(&[(h, 0, -1)], 1), 100).is_err());
        // outside the pack, including overflow
        assert!(parse_blocks_idx(&idx_bytes(&[(h, 10, 7)], 1), 16).is_err());
        assert!(
            parse_blocks_idx(&idx_bytes(&[(h, i64::MAX, i32::MAX)], 1), i64::MAX as u64).is_err()
        );
        assert!(parse_blocks_idx(&idx_bytes(&[(h, 16, 0)], 1), 16).is_ok());
        assert!(parse_blocks_idx(&idx_bytes(&[(h, 17, 0)], 1), 16).is_err());
        // a later duplicate wins
        let m = parse_blocks_idx(&idx_bytes(&[(h, 0, 1), (h, 4, 2)], 2), 16).unwrap();
        assert_eq!(m[&h], (4, 2));
        // extra trailing bytes are tolerated
        let mut v = idx_bytes(&[(h, 0, 1)], 1);
        v.extend_from_slice(&[0; 5]);
        assert!(parse_blocks_idx(&v, 16).is_ok());
    }

    #[test]
    fn corrupt_idx_is_refused_at_open() {
        let (d, _m) = mk(&MirrorOptions::default());
        let idx = std::fs::read(d.path().join("blocks.idx")).unwrap();
        std::fs::write(d.path().join("blocks.idx"), &idx[..idx.len() - 3]).unwrap();
        assert!(LocalMirrorSource::open(d.path()).is_err());
        // block range beyond the pack
        let pack = std::fs::read(d.path().join("blocks.pack")).unwrap();
        std::fs::write(d.path().join("blocks.idx"), &idx).unwrap();
        std::fs::write(d.path().join("blocks.pack"), &pack[..pack.len() / 2]).unwrap();
        let e = LocalMirrorSource::open(d.path())
            .err()
            .expect("must fail")
            .to_string();
        assert!(e.contains("outside blocks.pack"), "{e}");
        // empty pack with entries
        std::fs::write(d.path().join("blocks.pack"), b"").unwrap();
        assert!(LocalMirrorSource::open(d.path()).is_err());
    }

    #[test]
    fn layout_block_shorter_than_record_is_an_error() {
        use crate::layout::testutil::LayoutBuilder;
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let f = &m.loose[0];
        let h = sha1_of(&f.bytes);
        let l = LayoutBuilder::new()
            .block(h, f.bytes.len() as u32 + 1)
            .build();
        std::fs::write(d.path().join("layouts/TooLong.layout"), l).unwrap();
        let out = tempfile::tempdir().unwrap();
        let e = src
            .assemble_archive(
                "TooLong",
                &out.path().join("o.archive"),
                &CancelToken::new(),
            )
            .unwrap_err();
        assert!(e.to_string().contains("but the layout needs"), "{e}");
    }

    // ---- positioned reads instead of a memory map (audit install-4) ----

    /// A mirror folder whose pack holds one block of `len` bytes; returns the block's hash and bytes.
    fn one_block_mirror(len: usize) -> (tempfile::TempDir, [u8; 20], Vec<u8>) {
        let d = tempfile::tempdir().unwrap();
        let data = bytes_for("big block", len);
        let h = sha1_of(&data);
        std::fs::write(d.path().join("blocks.pack"), &data).unwrap();
        std::fs::write(
            d.path().join("blocks.idx"),
            idx_bytes(&[(h, 0, len as i32)], 1),
        )
        .unwrap();
        (d, h, data)
    }

    #[test]
    fn a_block_bigger_than_the_copy_buffer_is_copied_exactly() {
        let len = COPY_CHUNK * 2 + 12_345;
        let (d, h, data) = one_block_mirror(len);
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        src.write_block_to_file(&hex(&h), &out.path().join("o"))
            .unwrap();
        assert_eq!(std::fs::read(out.path().join("o")).unwrap(), data);
        // a prefix that ends inside the second chunk
        let mut got = Vec::new();
        let want = COPY_CHUNK + 777;
        src.copy_block_prefix(&h, want as u64, &mut got).unwrap();
        assert_eq!(got, data[..want]);
        // a zero-length prefix writes nothing
        let mut none = Vec::new();
        src.copy_block_prefix(&h, 0, &mut none).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn a_pack_that_lost_its_tail_is_an_error_naming_blocks_pack_not_a_crash() {
        // The old memory map ended the whole process with SIGBUS here.
        let (d, h, _data) = one_block_mirror(3000);
        let src = LocalMirrorSource::open(d.path()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(d.path().join("blocks.pack"))
            .unwrap()
            .set_len(1000)
            .unwrap();
        let out = tempfile::tempdir().unwrap();
        let e = src
            .write_block_to_file(&hex(&h), &out.path().join("o"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("blocks.pack"), "{e}");
        let mut sink = Vec::new();
        let e = src
            .copy_block_prefix(&h, 3000, &mut sink)
            .unwrap_err()
            .to_string();
        assert!(e.contains("blocks.pack"), "{e}");
        // and through the layout assembler
        let l = crate::layout::testutil::LayoutBuilder::new()
            .block(h, 3000)
            .build();
        std::fs::create_dir_all(d.path().join("layouts")).unwrap();
        std::fs::write(d.path().join("layouts/X.layout"), l).unwrap();
        let e = src
            .assemble_archive("X", &out.path().join("x.archive"), &CancelToken::new())
            .unwrap_err()
            .to_string();
        assert!(e.contains("blocks.pack"), "{e}");
    }

    // ---- read-only files, FAT-style modes, same-file copies (audit install-7, fs-kinds-5, install-2) ----

    #[cfg(unix)]
    fn set_mode(p: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_wildstar_exe_in_the_mirror_does_not_make_a_read_only_game_file() {
        let (d, m) = mk(&MirrorOptions::default());
        set_mode(&d.path().join("Wildstar.exe"), 0o444);
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let dst = out.path().join("g/Wildstar.exe");
        assert!(src.write_launcher_exe(&dst).unwrap());
        assert_eq!(
            std::fs::read(&dst).unwrap(),
            m.wildstar_exe.clone().unwrap()
        );
        assert_ne!(
            mode_of(&dst) & 0o200,
            0,
            "the copy must be writable by its owner"
        );
        // an install over a folder that already holds a read-only exe (from an older install) works too
        set_mode(&dst, 0o444);
        assert!(src.write_launcher_exe(&dst).unwrap());
        assert_eq!(std::fs::read(&dst).unwrap(), m.wildstar_exe.unwrap());
        assert_ne!(mode_of(&dst) & 0o200, 0);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_overwrite_a_read_only_destination() {
        // from the pack and from a loose file
        for mode in [PackMode::PackOnly, PackMode::LooseOnly] {
            let (d, m) = mk(&MirrorOptions {
                pack_mode: mode,
                ..Default::default()
            });
            let src = LocalMirrorSource::open(d.path()).unwrap();
            let out = tempfile::tempdir().unwrap();
            let p = out.path().join("f.bin");
            let f = &m.loose[0];
            let h = hex(&sha1_of(&f.bytes));
            std::fs::write(&p, b"old").unwrap();
            set_mode(&p, 0o444);
            src.write_block_to_file(&h, &p).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), f.bytes, "{mode:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_loose_block_copy_does_not_carry_the_mirrors_mode() {
        let (d, m) = mk(&MirrorOptions {
            pack_mode: PackMode::LooseOnly,
            ..Default::default()
        });
        let f = &m.loose[0];
        let h = hex(&sha1_of(&f.bytes));
        set_mode(&d.path().join(GENERATION).join(format!("{h}.bin")), 0o444);
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let p = out.path().join("f.bin");
        src.write_block_to_file(&h, &p).unwrap();
        assert_ne!(mode_of(&p) & 0o200, 0);
    }

    #[test]
    fn copying_the_wildstar_exe_onto_itself_leaves_it_intact() {
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let same = d.path().join("Wildstar.exe");
        assert!(src.write_launcher_exe(&same).unwrap());
        assert_eq!(
            std::fs::read(&same).unwrap(),
            m.wildstar_exe.clone().unwrap()
        );
        // through a differently spelled path to the same file
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        assert!(src
            .write_launcher_exe(&d.path().join("sub/../Wildstar.exe"))
            .unwrap());
        assert_eq!(std::fs::read(&same).unwrap(), m.wildstar_exe.unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn copying_the_wildstar_exe_onto_a_link_or_hard_link_of_itself_leaves_it_intact() {
        let (d, m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        let soft = out.path().join("soft.exe");
        std::os::unix::fs::symlink(d.path().join("Wildstar.exe"), &soft).unwrap();
        let hard = out.path().join("hard.exe");
        std::fs::hard_link(d.path().join("Wildstar.exe"), &hard).unwrap();
        assert!(src.write_launcher_exe(&soft).unwrap());
        assert!(src.write_launcher_exe(&hard).unwrap());
        assert_eq!(
            std::fs::read(d.path().join("Wildstar.exe")).unwrap(),
            m.wildstar_exe.unwrap()
        );
    }

    #[test]
    fn a_wildstar_exe_that_cannot_be_copied_names_both_paths() {
        let (d, _m) = mk(&MirrorOptions::default());
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let out = tempfile::tempdir().unwrap();
        // a folder sits where the file should go
        std::fs::create_dir_all(out.path().join("Wildstar.exe")).unwrap();
        let e = src
            .write_launcher_exe(&out.path().join("Wildstar.exe"))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("Could not create") && e.contains("Wildstar.exe"),
            "{e}"
        );
    }

    #[test]
    fn layout_total_size_reads_the_header_only() {
        let (d, m) = mk(&MirrorOptions {
            de_fr_layouts: false,
            ..Default::default()
        });
        let src = LocalMirrorSource::open(d.path()).unwrap();
        let want = m
            .archives
            .iter()
            .find(|a| a.rel_path == "Patch/ClientData.archive")
            .unwrap()
            .bytes
            .len() as u64;
        assert_eq!(src.layout_total_size("ClientData"), Some(want));
        assert_eq!(src.layout_total_size("ClientDataDE"), None);
        assert_eq!(src.layout_total_size("../x"), None);
        std::fs::write(d.path().join("layouts/Junk.layout"), b"junk").unwrap();
        assert_eq!(src.layout_total_size("Junk"), None);
    }
}
