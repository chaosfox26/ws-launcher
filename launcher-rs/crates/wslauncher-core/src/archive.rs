//! Reader for the WildStar 'KCAP' container, as used by `.index` files (SPEC-A section 9).
//!
//! Only index files (AIDX) are parsed; the installer never opens `.archive` files. Every offset and length
//! read from the input is bounds-checked: hostile or corrupt input returns `Error::Msg`, never a panic.

use crate::{Error, Result};
use std::collections::HashSet;
use std::path::Path;

/// On disk "KCAP" (little endian u32 0x5041434B).
const SIGNATURE: u32 = 0x5041_434B;
/// On disk "XDIA": an index file (AIDX).
const TYPE_AIDX: u32 = 0x4149_4458;
/// On disk "CRAA": an archive file (AARC).
const TYPE_AARC: u32 = 0x4141_5243;
const HEADER_SIZE: usize = 568;
const BLOCK_ENTRY_SIZE: usize = 16;
const FILE_ENTRY_SIZE: usize = 56;
const FOLDER_POINTER_SIZE: usize = 8;
/// Folder nesting limit (real indexes nest 1 deep; this only stops hostile recursion).
const MAX_DEPTH: usize = 64;
/// Longest joined path (in bytes) an index may contain. Real paths are far shorter; the cap only stops a
/// hostile index from sharing one huge name between many entries or levels and growing the path list
/// with the square of the file's size (audit formats-2).
const MAX_PATH_LEN: usize = 512;

/// FILETIME ticks (100 ns) between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;
/// Largest FILETIME a .NET `DateTime` can hold (9999-12-31); the C# reader throws above it.
const FILETIME_MAX: i64 = 2_650_467_743_999_999_999;

/// `FileEntry.Flags` bits.
pub const FLAG_FILE: u32 = 1;
pub const FLAG_DEFLATE: u32 = 2;
pub const FLAG_LZMA: u32 = 4;

/// One file listed by an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Relative path with `/` separators. Validated by [`is_safe_relative_path`].
    pub path: String,
    pub flags: u32,
    /// Windows FILETIME (100 ns ticks since 1601-01-01 UTC), already range-checked (0 ..= FILETIME_MAX).
    pub filetime: i64,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    /// SHA-1 of the stored block bytes; the key into the mirror.
    pub sha1: [u8; 20],
}

impl FileEntry {
    /// Lower-case hex of the SHA-1.
    pub fn hash_hex(&self) -> String {
        hex(&self.sha1)
    }

    /// `(seconds since the Unix epoch, nanoseconds)`; exact 100 ns precision, seconds may be negative
    /// for times before 1970.
    pub fn unix_time(&self) -> (i64, u32) {
        // `filetime` was range-checked at parse time, so this cannot fail for parsed entries.
        filetime_to_unix(self.filetime).unwrap_or((0, 0))
    }

    /// Size of the bytes that are stored in the mirror (and written to disk for a loose file).
    pub fn stored_size(&self) -> u64 {
        if self.flags & (FLAG_DEFLATE | FLAG_LZMA) != 0 {
            self.compressed_size
        } else {
            self.uncompressed_size
        }
    }
}

/// A parsed `.index` file.
#[derive(Clone, Debug)]
pub struct IndexFile {
    /// Root record version (1 or 2).
    pub version: u32,
    /// Build number from a version 1 root record (16042 for the real files).
    pub build_number: Option<u32>,
    files: Vec<FileEntry>,
}

/// The key two paths must differ in to be different files on a case-insensitive disk. NTFS and FAT fold by
/// upper-casing each character on its own, so this does the same (one character to one character; a
/// character whose upper-case is several, such as the German sharp s, stays as it is). Lower-casing the
/// text would miss pairs such as the two Greek sigmas, which share one capital (audit formats-5).
fn fold_case(path: &str) -> String {
    path.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

impl IndexFile {
    /// Parse an index from memory (SPEC-A 9.6). Enumeration order follows 9.5: for each folder, all child
    /// folders first (depth first, in pointer order), then the folder's own files in entry order.
    pub fn parse(data: &[u8]) -> Result<IndexFile> {
        let r = Reader::new(data)?;
        let (root_type, version, build_number, folder_block) = r.root_record()?;
        if root_type != TYPE_AIDX {
            return Err(Error::msg(format!(
                "Not an index file (archive type {root_type:#010x}, expected {TYPE_AIDX:#010x})."
            )));
        }
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        r.read_folder(folder_block, "", 0, &mut seen, &mut files)?;
        // The same path twice (ignoring case, as the manifest does) would make the installer write one
        // file from two threads, so the index is refused (audit formats-5).
        let mut names = HashSet::with_capacity(files.len());
        for f in &files {
            if !names.insert(fold_case(&f.path)) {
                return Err(Error::msg(format!("The index lists {:?} twice.", f.path)));
            }
        }
        Ok(IndexFile {
            version,
            build_number,
            files,
        })
    }

    /// Read and parse an index from disk.
    pub fn read(path: &Path) -> Result<IndexFile> {
        let data = std::fs::read(path)
            .map_err(|e| Error::msg(format!("Could not read {}: {e}", path.display())))?;
        IndexFile::parse(&data).map_err(|e| match e {
            Error::Msg(m) => Error::msg(format!("Failed to read file {}: {m}", path.display())),
            other => other,
        })
    }

    /// All files, every level, in enumeration order.
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }
}

/// Convert a Windows FILETIME to `(unix seconds, nanoseconds)`. Rejects values .NET would reject
/// (negative, or beyond year 9999).
pub fn filetime_to_unix(ft: i64) -> Result<(i64, u32)> {
    if !(0..=FILETIME_MAX).contains(&ft) {
        return Err(Error::msg(format!("Invalid file time value {ft}.")));
    }
    let unix_100ns = ft - FILETIME_UNIX_EPOCH;
    let secs = unix_100ns.div_euclid(10_000_000);
    let nanos = (unix_100ns.rem_euclid(10_000_000) * 100) as u32;
    Ok((secs, nanos))
}

/// Inverse of [`filetime_to_unix`] (used by tests and the builder).
pub fn unix_to_filetime(secs: i64, nanos: u32) -> i64 {
    secs * 10_000_000 + (nanos / 100) as i64 + FILETIME_UNIX_EPOCH
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Parse 40 hex digits (either case) into a SHA-1.
pub fn parse_hash_hex(s: &str) -> Option<[u8; 20]> {
    let b = s.as_bytes();
    if b.len() != 40 {
        return None;
    }
    let nib = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = [0u8; 20];
    for i in 0..20 {
        out[i] = (nib(b[2 * i])? << 4) | nib(b[2 * i + 1])?;
    }
    Some(out)
}

/// Path-safety rule for names that come out of an index (SPEC-A 6.4): relative, `/` separated, no empty
/// component, no `.` or `..` component, no NUL, no backslash. The rule is the same on Windows and
/// Linux, so it also rejects what Windows treats specially: any `:` in a component (a drive prefix
/// such as `C:` or an NTFS stream such as `a:stream`), a component ending in `.` or a space (Windows
/// silently renames it), and a reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`,
/// `LPT1`-`LPT9` and their superscript forms, `CONIN$`, `CONOUT$`, any case, with or without an extension,
/// such as `nul.txt`, and also `nul .txt`: Windows drops the spaces before the extension). It also
/// refuses control characters, line and paragraph separators, bidi override and isolate marks (they
/// can change what a path looks like in a message) and the characters Windows refuses in a name:
/// `<`, `>`, `"`, `|`, `?` and `*`.
pub fn is_safe_relative_path(p: &str) -> bool {
    if p.is_empty()
        || p.starts_with('/')
        || p.contains('\0')
        || p.contains('\\')
        || p.chars().any(is_unwanted_name_char)
    {
        return false;
    }
    p.split('/').all(|c| {
        if c.is_empty() || c == "." || c == ".." {
            return false;
        }
        if c.contains(':') || c.ends_with('.') || c.ends_with(' ') {
            return false;
        }
        !is_reserved_device_name(c)
    })
}

/// A character no index path may contain: control characters (including DEL and the C1 range), the line
/// and paragraph separators, the bidi marks and overrides, and the characters Windows refuses in a file
/// name. `:` and `\\` are handled by the callers.
fn is_unwanted_name_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' // line and paragraph separator
            | '\u{200e}' | '\u{200f}' | '\u{61c}' // left-to-right / right-to-left / Arabic letter marks
            | '\u{202a}'..='\u{202e}' // embeddings and overrides
            | '\u{2066}'..='\u{2069}' // isolates
            | '<' | '>' | '"' | '|' | '?' | '*'
        )
}

/// True if `component` is a Windows reserved device name, ignoring case, any extension and any spaces
/// between the name and its extension (`nul .txt`; Windows strips them):
/// `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, and `COM`/`LPT` followed by `1`-`9` or a superscript
/// `1`, `2` or `3` (Windows treats those as devices too).
pub(crate) fn is_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let up = stem.trim_end_matches(' ').to_uppercase();
    match up.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let mut chars = up.chars();
            let head: String = chars.by_ref().take(3).collect();
            (head == "COM" || head == "LPT")
                && matches!(
                    chars.next(),
                    Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
                )
                && chars.next().is_none()
        }
    }
}

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn le_i32(b: &[u8], off: usize) -> i32 {
    le_u32(b, off) as i32
}
fn le_u64(b: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}
fn le_i64(b: &[u8], off: usize) -> i64 {
    le_u64(b, off) as i64
}

struct Reader<'a> {
    data: &'a [u8],
    /// (offset, size) per block, already validated to lie inside `data`.
    blocks: Vec<(usize, usize)>,
    root_block: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        if data.len() < HEADER_SIZE {
            return Err(Error::msg(format!(
                "The file is too short to be an archive or index ({} bytes, need at least {HEADER_SIZE}).",
                data.len()
            )));
        }
        let sig = le_u32(data, 0);
        if sig != SIGNATURE {
            return Err(Error::msg(format!(
                "File header value {sig:#010x} does not match expected {SIGNATURE:#010x}."
            )));
        }
        let table_offset = le_u64(data, 536);
        let block_count = le_i64(data, 544);
        let root_index = le_i64(data, 552);
        if block_count < 0 {
            return Err(Error::msg("The block table has a negative length."));
        }
        let table_len = (block_count as u64)
            .checked_mul(BLOCK_ENTRY_SIZE as u64)
            .ok_or_else(|| Error::msg("The block table is too large."))?;
        let table_end = table_offset
            .checked_add(table_len)
            .ok_or_else(|| Error::msg("The block table lies outside the file."))?;
        if table_end > data.len() as u64 {
            return Err(Error::msg("The block table lies outside the file."));
        }
        let mut blocks = Vec::with_capacity(block_count as usize);
        for i in 0..block_count as usize {
            let at = table_offset as usize + i * BLOCK_ENTRY_SIZE;
            let off = le_u64(data, at);
            let size = le_u64(data, at + 8);
            let end = off
                .checked_add(size)
                .ok_or_else(|| Error::msg(format!("Block {i} lies outside the file.")))?;
            if end > data.len() as u64 {
                return Err(Error::msg(format!("Block {i} lies outside the file.")));
            }
            blocks.push((off as usize, size as usize));
        }
        if root_index < 0 || root_index >= block_count {
            return Err(Error::msg("The root block index is out of range."));
        }
        Ok(Reader {
            data,
            blocks,
            root_block: root_index as usize,
        })
    }

    fn block(&self, index: i64) -> Result<&'a [u8]> {
        if index < 0 || index as usize >= self.blocks.len() {
            return Err(Error::msg(format!("Block index {index} is out of range.")));
        }
        let (off, size) = self.blocks[index as usize];
        Ok(&self.data[off..off + size])
    }

    /// Returns `(archive type, version, build number (version 1), folder block index)`.
    fn root_record(&self) -> Result<(u32, u32, Option<u32>, i64)> {
        let b = self.block(self.root_block as i64)?;
        if b.len() < 8 {
            return Err(Error::msg("The root record is truncated."));
        }
        let ty = le_u32(b, 0);
        if ty != TYPE_AIDX && ty != TYPE_AARC {
            return Err(Error::msg(format!("Unknown archive type: {ty:#010x}.")));
        }
        let version = le_u32(b, 4);
        let (build, next) = match version {
            1 => {
                if b.len() < 12 {
                    return Err(Error::msg("The root record is truncated."));
                }
                (Some(le_u32(b, 8)), 12)
            }
            2 => {
                if b.len() < 12 {
                    return Err(Error::msg("The root record is truncated."));
                }
                (None, 12)
            }
            v => {
                return Err(Error::msg(format!(
                    "Unknown file version {v} for archive type {ty:#010x}."
                )))
            }
        };
        if b.len() < next + 4 {
            return Err(Error::msg("The root record is truncated."));
        }
        Ok((ty, version, build, le_i32(b, next) as i64))
    }

    fn read_folder(
        &self,
        block_index: i64,
        parent: &str,
        depth: usize,
        seen: &mut HashSet<i64>,
        out: &mut Vec<FileEntry>,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::msg("Folders are nested too deeply."));
        }
        if !seen.insert(block_index) {
            return Err(Error::msg(format!(
                "Folder block {block_index} is referenced twice."
            )));
        }
        let b = self.block(block_index)?;
        if b.len() < 8 {
            return Err(Error::msg("A folder block is truncated."));
        }
        let subdirs = le_i32(b, 0);
        let files = le_i32(b, 4);
        if subdirs < 0 || files < 0 {
            return Err(Error::msg("A folder block has a negative entry count."));
        }
        let (subdirs, files) = (subdirs as usize, files as usize);
        // dataSize = 8 + 8 * subdirs + 56 * files; the name table follows.
        let data_size = subdirs
            .checked_mul(FOLDER_POINTER_SIZE)
            .and_then(|a| {
                files
                    .checked_mul(FILE_ENTRY_SIZE)
                    .and_then(|f| a.checked_add(f))
            })
            .and_then(|s| s.checked_add(8))
            .ok_or_else(|| Error::msg("A folder block is too large."))?;
        if data_size > b.len() {
            return Err(Error::msg(
                "A folder block is shorter than its entry count.",
            ));
        }
        let names = &b[data_size..];
        // Entries cannot take less room than their records, and blocks of a real index never overlap,
        // so all files together fit in `data.len() / 56`. Hostile blocks that share the same bytes would
        // otherwise be counted again and again (audit formats-2).
        if out.len().saturating_add(files) > self.data.len() / FILE_ENTRY_SIZE {
            return Err(Error::msg(
                "The index lists more files than the file can hold.",
            ));
        }

        // Child folders first, in pointer order, each followed by its descendants.
        for i in 0..subdirs {
            let at = 8 + i * FOLDER_POINTER_SIZE;
            let name_off = le_u32(b, at) as usize;
            let child_block = le_i32(b, at + 4) as i64;
            let name = read_name(names, name_off)?;
            let path = join_path(parent, &name)?;
            self.read_folder(child_block, &path, depth + 1, seen, out)?;
        }
        // Then this folder's files.
        let base = 8 + subdirs * FOLDER_POINTER_SIZE;
        for i in 0..files {
            let at = base + i * FILE_ENTRY_SIZE;
            let name_off = le_i32(b, at);
            if name_off < 0 {
                return Err(Error::msg("A file entry has a negative name offset."));
            }
            let name = read_name(names, name_off as usize)?;
            let path = join_path(parent, &name)?;
            let flags = le_u32(b, at + 4);
            let filetime = le_i64(b, at + 8);
            filetime_to_unix(filetime).map_err(|_| {
                Error::msg(format!("{path:?} has an invalid file time ({filetime})."))
            })?;
            let unc = le_i64(b, at + 16);
            let comp = le_i64(b, at + 24);
            if unc < 0 || comp < 0 {
                return Err(Error::msg(format!("{path:?} has a negative size.")));
            }
            let mut sha1 = [0u8; 20];
            sha1.copy_from_slice(&b[at + 32..at + 52]);
            out.push(FileEntry {
                path,
                flags,
                filetime,
                uncompressed_size: unc as u64,
                compressed_size: comp as u64,
                sha1,
            });
        }
        Ok(())
    }
}

/// NUL-terminated UTF-8 string at `off` in the name table.
fn read_name(names: &[u8], off: usize) -> Result<String> {
    if off >= names.len() {
        return Err(Error::msg("A name offset lies outside its folder block."));
    }
    let rest = &names[off..];
    let end = rest
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| Error::msg("A name in a folder block is not terminated."))?;
    std::str::from_utf8(&rest[..end])
        .map(|s| s.to_string())
        .map_err(|_| Error::msg("A name in a folder block is not valid UTF-8."))
}

fn join_path(parent: &str, name: &str) -> Result<String> {
    // Length first, so a huge shared name is never copied into a bigger string.
    let joined_len = if parent.is_empty() {
        name.len()
    } else {
        parent.len().saturating_add(1).saturating_add(name.len())
    };
    if joined_len > MAX_PATH_LEN {
        return Err(Error::msg(format!(
            "The index has a path longer than {MAX_PATH_LEN} bytes."
        )));
    }
    let full = if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    };
    if !is_safe_relative_path(&full) {
        return Err(Error::msg(format!(
            "The index has an unsafe path: {full:?}"
        )));
    }
    Ok(full)
}

/// Builder for synthetic `.index` files. Compiled for this crate's tests and, with the cargo feature
/// `testutil`, for other crates' tests.
#[cfg(any(test, feature = "testutil"))]
pub mod testutil {
    use super::*;

    /// One file to put in a synthetic index.
    #[derive(Clone, Debug)]
    pub struct BuilderFile {
        pub path: String,
        pub flags: u32,
        pub filetime: i64,
        pub uncompressed_size: i64,
        pub compressed_size: i64,
        pub sha1: [u8; 20],
    }

    #[derive(Default)]
    struct Node {
        name: String,
        folders: Vec<Node>,
        files: Vec<(String, BuilderFile)>,
    }

    impl Node {
        fn folder_mut(&mut self, name: &str) -> &mut Node {
            if let Some(i) = self.folders.iter().position(|f| f.name == name) {
                return &mut self.folders[i];
            }
            self.folders.push(Node {
                name: name.to_string(),
                ..Default::default()
            });
            self.folders.last_mut().unwrap()
        }
    }

    /// Builds a valid AIDX (version 1, build 16042) index.
    #[derive(Default)]
    pub struct IndexBuilder {
        root: Node,
    }

    impl IndexBuilder {
        pub fn new() -> Self {
            Self::default()
        }

        /// Add a file whose path may contain `/` (folders are created in first-use order).
        pub fn file(
            mut self,
            path: &str,
            flags: u32,
            filetime: i64,
            uncompressed_size: i64,
            compressed_size: i64,
            sha1: [u8; 20],
        ) -> Self {
            let mut parts: Vec<&str> = path.split('/').collect();
            let leaf = parts.pop().unwrap().to_string();
            let mut node = &mut self.root;
            for p in parts {
                node = node.folder_mut(p);
            }
            node.files.push((
                leaf.clone(),
                BuilderFile {
                    path: path.to_string(),
                    flags,
                    filetime,
                    uncompressed_size,
                    compressed_size,
                    sha1,
                },
            ));
            self
        }

        /// Add a plain loose file entry: flags 1, both sizes equal.
        pub fn loose(self, path: &str, filetime: i64, size: i64, sha1: [u8; 20]) -> Self {
            self.file(path, FLAG_FILE, filetime, size, size, sha1)
        }

        pub fn build(&self) -> Vec<u8> {
            let mut blocks: Vec<Vec<u8>> = vec![Vec::new()]; // block 0 is the empty block
            let folder_block = emit_folder(&self.root, &mut blocks);
            let mut root = Vec::new();
            root.extend_from_slice(&TYPE_AIDX.to_le_bytes());
            root.extend_from_slice(&1u32.to_le_bytes());
            root.extend_from_slice(&16042u32.to_le_bytes());
            root.extend_from_slice(&(folder_block as i32).to_le_bytes());
            blocks.push(root);
            let root_index = blocks.len() - 1;
            assemble_file(blocks, root_index)
        }
    }

    fn emit_folder(node: &Node, blocks: &mut Vec<Vec<u8>>) -> usize {
        let my_index = blocks.len();
        blocks.push(Vec::new());
        let child_blocks: Vec<usize> = node
            .folders
            .iter()
            .map(|f| emit_folder(f, blocks))
            .collect();

        let mut names: Vec<u8> = Vec::new();
        let add_name = |n: &str, names: &mut Vec<u8>| -> u32 {
            let off = names.len() as u32;
            names.extend_from_slice(n.as_bytes());
            names.push(0);
            off
        };
        let mut b = Vec::new();
        b.extend_from_slice(&(node.folders.len() as i32).to_le_bytes());
        b.extend_from_slice(&(node.files.len() as i32).to_le_bytes());
        for (f, cb) in node.folders.iter().zip(&child_blocks) {
            let off = add_name(&f.name, &mut names);
            b.extend_from_slice(&off.to_le_bytes());
            b.extend_from_slice(&(*cb as i32).to_le_bytes());
        }
        for (leaf, f) in &node.files {
            let off = add_name(leaf, &mut names);
            b.extend_from_slice(&(off as i32).to_le_bytes());
            b.extend_from_slice(&f.flags.to_le_bytes());
            b.extend_from_slice(&f.filetime.to_le_bytes());
            b.extend_from_slice(&f.uncompressed_size.to_le_bytes());
            b.extend_from_slice(&f.compressed_size.to_le_bytes());
            b.extend_from_slice(&f.sha1);
            b.extend_from_slice(&0u32.to_le_bytes());
        }
        b.extend_from_slice(&names);
        blocks[my_index] = b;
        my_index
    }

    /// Lay blocks out after the 568-byte header (16-byte aligned), block table at the end.
    pub fn assemble_file(blocks: Vec<Vec<u8>>, root_index: usize) -> Vec<u8> {
        let mut out = vec![0u8; HEADER_SIZE];
        let mut table: Vec<(u64, u64)> = Vec::new();
        for b in &blocks {
            if b.is_empty() {
                table.push((0, 0));
                continue;
            }
            while !out.len().is_multiple_of(16) {
                out.push(0);
            }
            table.push((out.len() as u64, b.len() as u64));
            out.extend_from_slice(b);
        }
        while !out.len().is_multiple_of(16) {
            out.push(0);
        }
        let table_offset = out.len() as u64;
        for (o, s) in &table {
            out.extend_from_slice(&o.to_le_bytes());
            out.extend_from_slice(&s.to_le_bytes());
        }
        let total = out.len() as u64;
        out[0..4].copy_from_slice(b"KCAP");
        out[4..8].copy_from_slice(&1u32.to_le_bytes());
        out[520..528].copy_from_slice(&total.to_le_bytes());
        out[536..544].copy_from_slice(&table_offset.to_le_bytes());
        out[544..552].copy_from_slice(&(table.len() as i64).to_le_bytes());
        out[552..560].copy_from_slice(&(root_index as i64).to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    fn h(n: u8) -> [u8; 20] {
        [n; 20]
    }

    #[test]
    fn filetime_vector_from_spec() {
        // SPEC-A 9.4: 0x01D44EDD9EEAE47F => 1537226686 s + 151,999,900 ns
        let (s, n) = filetime_to_unix(0x01D4_4EDD_9EEA_E47F).unwrap();
        assert_eq!((s, n), (1_537_226_686, 151_999_900));
        assert_eq!(unix_to_filetime(s, n), 0x01D4_4EDD_9EEA_E47F);
        // client binary vector
        let (s, n) = filetime_to_unix(0x01D4_4EDD_9D7B_BA49).unwrap();
        assert_eq!((s, n), (1_537_226_683, 745_748_100));
    }

    #[test]
    fn filetime_rejects_out_of_range() {
        assert!(filetime_to_unix(-1).is_err());
        assert!(filetime_to_unix(i64::MAX).is_err());
        assert!(filetime_to_unix(FILETIME_MAX + 1).is_err());
        assert_eq!(filetime_to_unix(FILETIME_UNIX_EPOCH).unwrap(), (0, 0));
        // before 1970: seconds negative, nanos still in range
        let (s, n) = filetime_to_unix(FILETIME_UNIX_EPOCH - 1).unwrap();
        assert_eq!((s, n), (-1, 999_999_900));
        assert_eq!(filetime_to_unix(0).unwrap().0, -11_644_473_600);
    }

    #[test]
    fn hex_helpers_roundtrip() {
        let hh = [
            0x00, 0x01, 0xab, 0xff, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0,
            0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x0f,
        ];
        let s = hex(&hh);
        assert_eq!(s, "0001abff102030405060708090a0b0c0d0e0f00f");
        assert_eq!(parse_hash_hex(&s), Some(hh));
        assert_eq!(parse_hash_hex(&s.to_uppercase()), Some(hh));
        assert_eq!(parse_hash_hex(&s[1..]), None);
        assert_eq!(parse_hash_hex(&format!("{}g", &s[..39])), None);
        assert_eq!(parse_hash_hex("../../etc/passwd"), None);
    }

    #[test]
    fn path_safety() {
        for ok in [
            "a",
            "a/b",
            "Client.index",
            "locales/en-US.pak",
            "a..b",
            "a b/c.d",
            ".hidden",
            "Client64/WildStar64.exe",
            "a.b/c-d_e",
            "Patch/ClientData.index",
            "Bin/Client.dll",
            "console.txt",
            "COM0",
            "COM10",
            "LPT",
            "nulls",
            "CONIN",
            "CON$X",
        ] {
            assert!(is_safe_relative_path(ok), "{ok}");
        }
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "a//b",
            "a/",
            "../x",
            "a/../b",
            "a/..",
            ".",
            "a/./b",
            "a\\b",
            "a\0b",
            "C:/x",
            "c:x",
            "a/D:y",
            // NTFS streams and other colons.
            "a/b:stream",
            "x:y",
            "ab:c",
            "a/b::$DATA",
            // Trailing dot or space (Windows silently renames these).
            "dir./f",
            "f.",
            "f ",
            "a/b /c",
            // Windows reserved device names, any case, with or without an extension.
            "CON",
            "con",
            "PRN",
            "AUX",
            "NUL",
            "dir/nul.txt",
            "Aux.tar.gz",
            "COM1",
            "com9.dat",
            "LPT1",
            "a/lpt9",
            "CONIN$",
            "conout$.txt",
            "COM\u{b9}.txt",
            "a/LPT\u{b2}",
            "com\u{b3}",
            // A space before the extension does not hide a device name from Windows (audit formats-8).
            "COM1 .dll",
            "nul .txt",
            "a/Con  .x",
            "aux .tar.gz",
            "LPT\u{b2} .dat",
            "CONIN$ .x",
            // Control, line-break and bidi characters, and characters Windows refuses (audit formats-9).
            "a\nb",
            "a\tb",
            "a\u{1b}[31m",
            "a\u{7f}",
            "a\u{85}b",
            "a\u{2028}b",
            "a\u{202e}gnp.exe",
            "a\u{2066}b",
            "a\u{2069}b",
            "a\u{200e}b",
            "a\u{200f}b",
            "a\u{61c}b",
            "a<b",
            "a>b",
            "a\"b",
            "a|b",
            "a?b",
            "a*b",
            "dir/f*.txt",
        ] {
            assert!(!is_safe_relative_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn roundtrip_nested_with_enumeration_order() {
        let data = IndexBuilder::new()
            .loose("top1.bin", 100_000_000_000_000_000, 10, h(1))
            .loose("locales/en.pak", 116_444_736_010_000_000, 20, h(2))
            .loose("locales/deep/x.bin", 116_444_736_020_000_005, 30, h(3))
            .loose("locales/de.pak", 116_444_736_030_000_000, 40, h(4))
            .loose("top2.bin", 116_444_736_040_000_000, 50, h(5))
            .file("c.bin", 5, 116_444_736_050_000_000, 100, 60, h(6))
            .build();
        let idx = IndexFile::parse(&data).unwrap();
        assert_eq!(idx.version, 1);
        assert_eq!(idx.build_number, Some(16042));
        let paths: Vec<&str> = idx.files().iter().map(|f| f.path.as_str()).collect();
        // child folders first (depth first), then the folder's own files
        assert_eq!(
            paths,
            [
                "locales/deep/x.bin",
                "locales/en.pak",
                "locales/de.pak",
                "top1.bin",
                "top2.bin",
                "c.bin"
            ]
        );
        let x = &idx.files()[0];
        assert_eq!(x.uncompressed_size, 30);
        assert_eq!(x.unix_time(), (2, 500));
        assert_eq!(x.sha1, h(3));
        assert_eq!(x.hash_hex(), "03".repeat(20));
        let c = idx.files().last().unwrap();
        assert_eq!(
            (c.flags, c.uncompressed_size, c.compressed_size),
            (5, 100, 60)
        );
        assert_eq!(c.stored_size(), 60);
        assert_eq!(idx.files()[1].stored_size(), 20);
    }

    #[test]
    fn empty_index_is_valid() {
        let data = IndexBuilder::new().build();
        assert!(IndexFile::parse(&data).unwrap().files().is_empty());
    }

    #[test]
    fn utf8_names() {
        let data = IndexBuilder::new()
            .loose("Größe/日本.txt", 116_444_736_000_000_000, 1, h(9))
            .build();
        let idx = IndexFile::parse(&data).unwrap();
        assert_eq!(idx.files()[0].path, "Größe/日本.txt");
    }

    #[test]
    fn rejects_short_and_bad_signature() {
        assert!(IndexFile::parse(&[]).is_err());
        assert!(IndexFile::parse(&[0u8; 567]).is_err());
        let mut d = IndexBuilder::new()
            .loose("a", 116_444_736_000_000_000, 1, h(1))
            .build();
        d[0] = b'X';
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("does not match expected"), "{e}");
    }

    fn base() -> Vec<u8> {
        IndexBuilder::new()
            .loose("a/b.bin", 116_444_736_000_000_000, 1, h(1))
            .loose("c.bin", 116_444_736_000_000_000, 1, h(2))
            .build()
    }

    fn put_u64(d: &mut [u8], off: usize, v: u64) {
        d[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn rejects_bad_header_fields() {
        // block count huge
        let mut d = base();
        put_u64(&mut d, 544, i64::MAX as u64);
        assert!(IndexFile::parse(&d).is_err());
        // block count negative
        let mut d = base();
        put_u64(&mut d, 544, (-1i64) as u64);
        assert!(IndexFile::parse(&d).is_err());
        // table offset beyond the file / overflowing
        let mut d = base();
        put_u64(&mut d, 536, u64::MAX - 3);
        assert!(IndexFile::parse(&d).is_err());
        let mut d = base();
        let len = d.len() as u64;
        put_u64(&mut d, 536, len);
        assert!(IndexFile::parse(&d).is_err());
        // root index out of range / negative
        let mut d = base();
        put_u64(&mut d, 552, 9999);
        assert!(IndexFile::parse(&d).is_err());
        let mut d = base();
        put_u64(&mut d, 552, (-5i64) as u64);
        assert!(IndexFile::parse(&d).is_err());
    }

    /// Offset of block `i`'s table entry.
    fn table_entry(d: &[u8], i: usize) -> usize {
        le_u64(d, 536) as usize + i * 16
    }

    #[test]
    fn rejects_block_outside_file_and_overflow() {
        let mut d = base();
        let n = le_i64(&d, 544) as usize;
        let at = table_entry(&d, n - 1); // root record block
        let len = d.len() as u64;
        put_u64(&mut d, at, len - 4);
        assert!(IndexFile::parse(&d).is_err());
        let mut d = base();
        let at = table_entry(&d, 1);
        put_u64(&mut d, at, u64::MAX);
        put_u64(&mut d, at + 8, 16);
        assert!(IndexFile::parse(&d).is_err());
        let mut d = base();
        let at = table_entry(&d, 1);
        put_u64(&mut d, at + 8, u64::MAX);
        assert!(IndexFile::parse(&d).is_err());
    }

    #[test]
    fn rejects_bad_root_record() {
        let n = |d: &Vec<u8>| le_i64(d, 544) as usize;
        // wrong archive type (AARC is not an index)
        let mut d = base();
        let root = le_u64(&d, table_entry(&d, n(&d) - 1)) as usize;
        d[root..root + 4].copy_from_slice(&TYPE_AARC.to_le_bytes());
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("Not an index file"), "{e}");
        // unknown type
        let mut d = base();
        d[root..root + 4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("Unknown archive type"));
        // unknown version
        let mut d = base();
        d[root + 4..root + 8].copy_from_slice(&7u32.to_le_bytes());
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("Unknown file version 7"));
        // truncated root record
        let mut d = base();
        let at = table_entry(&d, n(&d) - 1);
        put_u64(&mut d, at + 8, 6);
        assert!(IndexFile::parse(&d).is_err());
        put_u64(&mut d, at + 8, 12);
        assert!(IndexFile::parse(&d).is_err());
        // folder block index out of range
        let mut d = base();
        d[root + 12..root + 16].copy_from_slice(&500i32.to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        d[root + 12..root + 16].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
    }

    #[test]
    fn version_2_root_record_accepted() {
        let mut d = base();
        let n = le_i64(&d, 544) as usize;
        let root = le_u64(&d, table_entry(&d, n - 1)) as usize;
        d[root + 4..root + 8].copy_from_slice(&2u32.to_le_bytes());
        let idx = IndexFile::parse(&d).unwrap();
        assert_eq!(idx.version, 2);
        assert_eq!(idx.build_number, None);
        assert_eq!(idx.files().len(), 2);
    }

    fn folder_block_off(d: &[u8], i: usize) -> usize {
        le_u64(d, table_entry(d, i)) as usize
    }

    #[test]
    fn rejects_bad_folder_blocks() {
        // block 1 = root folder (emitted first), block 2 = "a" folder
        let d0 = base();
        let root = folder_block_off(&d0, 1);
        // negative counts
        let mut d = d0.clone();
        d[root..root + 4].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        // counts larger than the block
        let mut d = d0.clone();
        d[root + 4..root + 8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        let mut d = d0.clone();
        d[root..root + 4].copy_from_slice(&i32::MAX.to_le_bytes());
        d[root + 4..root + 8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        // child folder pointer to the root itself (cycle)
        let mut d = d0.clone();
        d[root + 12..root + 16].copy_from_slice(&1i32.to_le_bytes());
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("referenced twice"), "{e}");
        // child folder pointer out of range
        let mut d = d0.clone();
        d[root + 12..root + 16].copy_from_slice(&77i32.to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        // block too small for its header
        let mut d = d0.clone();
        let at = table_entry(&d, 1);
        put_u64(&mut d, at + 8, 4);
        assert!(IndexFile::parse(&d).is_err());
    }

    #[test]
    fn rejects_bad_names() {
        let d0 = IndexBuilder::new()
            .loose("x.bin", 116_444_736_000_000_000, 1, h(1))
            .build();
        let root = folder_block_off(&d0, 1);
        let entry = root + 8;
        // name offset beyond the table
        let mut d = d0.clone();
        d[entry..entry + 4].copy_from_slice(&9999i32.to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        // negative name offset
        let mut d = d0.clone();
        d[entry..entry + 4].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(IndexFile::parse(&d).is_err());
        // unterminated name: overwrite the NUL (last byte of the block)
        let mut d = d0.clone();
        let size = le_u64(&d, table_entry(&d, 1) + 8) as usize;
        d[root + size - 1] = b'z';
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("not terminated"), "{e}");
        // invalid UTF-8
        let mut d = d0.clone();
        d[root + size - 2] = 0xFF;
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("UTF-8"));
    }

    #[test]
    fn rejects_unsafe_paths_in_index() {
        for bad in [
            "../evil.bin",
            "a/../../evil.bin",
            "/abs.bin",
            "a\\b.bin",
            "a//b.bin",
            "./a.bin",
            "C:/x.bin",
        ] {
            // the builder happily writes these; the reader must refuse them
            let d = IndexBuilder::new()
                .loose(bad, 116_444_736_000_000_000, 1, h(1))
                .build();
            let r = IndexFile::parse(&d);
            assert!(r.is_err(), "{bad:?} should be rejected");
        }
        // empty name (a NUL right at the offset)
        let d0 = IndexBuilder::new()
            .loose("x", 116_444_736_000_000_000, 1, h(1))
            .build();
        let root = folder_block_off(&d0, 1);
        let size = le_u64(&d0, table_entry(&d0, 1) + 8) as usize;
        let mut d = d0.clone();
        d[root + size - 2] = 0; // name "x\0" -> "\0\0"
        assert!(IndexFile::parse(&d).is_err());
        // an embedded NUL ends the name early, it can never smuggle a NUL into a path
        let d = IndexBuilder::new()
            .loose("ab", 116_444_736_000_000_000, 1, h(1))
            .build();
        let size = le_u64(&d, table_entry(&d, 1) + 8) as usize;
        let root = folder_block_off(&d, 1);
        let mut d2 = d.clone();
        d2[root + size - 3] = 0;
        assert!(IndexFile::parse(&d2).is_err());
    }

    #[test]
    fn control_bidi_and_windows_refused_characters_are_refused_in_an_index() {
        // The error shows the path escaped, so a terminal escape or a bidi override cannot reach the
        // screen raw (audit formats-9).
        for (bad, shown) in [
            ("a\u{1b}[2Jb", "\"a\\u{1b}[2Jb\""),
            ("x\u{202e}gnp.exe", "\"x\\u{202e}gnp.exe\""),
            ("dir/a?b", "\"dir/a?b\""),
            ("nul .txt", "\"nul .txt\""),
        ] {
            let d = IndexBuilder::new()
                .loose(bad, 116_444_736_000_000_000, 1, h(1))
                .build();
            let e = IndexFile::parse(&d).unwrap_err().to_string();
            assert_eq!(
                e,
                format!("The index has an unsafe path: {shown}"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_bad_times_and_sizes() {
        let d = IndexBuilder::new().loose("x", -5, 1, h(1)).build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("file time"));
        let d = IndexBuilder::new().loose("x", i64::MAX, 1, h(1)).build();
        assert!(IndexFile::parse(&d).is_err());
        let d = IndexBuilder::new()
            .file("x", 1, 116_444_736_000_000_000, -1, 1, h(1))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("negative size"));
        let d = IndexBuilder::new()
            .file("x", 1, 116_444_736_000_000_000, 1, -1, h(1))
            .build();
        assert!(IndexFile::parse(&d).is_err());
    }

    #[test]
    fn deep_nesting_is_refused_not_overflowed() {
        let mut path = String::new();
        for i in 0..(MAX_DEPTH + 5) {
            path.push_str(&format!("d{i}/"));
        }
        path.push_str("f.bin");
        let d = IndexBuilder::new()
            .loose(&path, 116_444_736_000_000_000, 1, h(1))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("nested too deeply"));
    }

    /// Hand-built folder block: `subdirs` = (name, child block), `files` = names (all entries equal).
    fn folder_block(subdirs: &[(&str, usize)], files: &[&str]) -> Vec<u8> {
        let mut names = Vec::new();
        let mut put = |n: &str| {
            let off = names.len() as u32;
            names.extend_from_slice(n.as_bytes());
            names.push(0);
            off
        };
        let mut b = Vec::new();
        b.extend_from_slice(&(subdirs.len() as i32).to_le_bytes());
        b.extend_from_slice(&(files.len() as i32).to_le_bytes());
        for (n, child) in subdirs {
            b.extend_from_slice(&put(n).to_le_bytes());
            b.extend_from_slice(&(*child as i32).to_le_bytes());
        }
        for n in files {
            b.extend_from_slice(&(put(n) as i32).to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes());
            b.extend_from_slice(&116_444_736_000_000_000i64.to_le_bytes());
            b.extend_from_slice(&1i64.to_le_bytes());
            b.extend_from_slice(&1i64.to_le_bytes());
            b.extend_from_slice(&[7u8; 20]);
            b.extend_from_slice(&0u32.to_le_bytes());
        }
        b.extend_from_slice(&names);
        b
    }

    /// An AIDX root record (version 1) pointing at folder block `folder`.
    fn root_record(folder: usize) -> Vec<u8> {
        let mut r = Vec::new();
        r.extend_from_slice(&TYPE_AIDX.to_le_bytes());
        r.extend_from_slice(&1u32.to_le_bytes());
        r.extend_from_slice(&16042u32.to_le_bytes());
        r.extend_from_slice(&(folder as i32).to_le_bytes());
        r
    }

    #[test]
    fn aliased_file_blocks_cannot_multiply_the_entry_count() {
        // Block 1 holds 200 file entries. Blocks 3.. are tiny placeholders whose table rows are then
        // pointed at block 1's bytes, so a small file would expand to 200 * 100 = 20,000 entries.
        const COPIES: usize = 100;
        let names: Vec<String> = (0..200).map(|i| format!("f{i}.bin")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let shared = folder_block(&[], &name_refs);
        let dir_names: Vec<String> = (0..COPIES).map(|i| format!("d{i}")).collect();
        let subdirs: Vec<(&str, usize)> = dir_names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), 3 + i))
            .collect();
        let mut blocks = vec![Vec::new(), shared, folder_block(&subdirs, &[])];
        for _ in 0..COPIES {
            blocks.push(folder_block(&[], &[]));
        }
        blocks.push(root_record(2));
        let root = blocks.len() - 1;
        let mut d = assemble_file(blocks, root);
        let shared_row = table_entry(&d, 1);
        let (off, size) = (le_u64(&d, shared_row), le_u64(&d, shared_row + 8));
        for i in 0..COPIES {
            let row = table_entry(&d, 3 + i);
            put_u64(&mut d, row, off);
            put_u64(&mut d, row + 8, size);
        }
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("more files than the file can hold"), "{e}");
        // The same layout with ONE copy is a normal index and still parses.
        let one = vec![
            Vec::new(),
            folder_block(&[], &name_refs),
            folder_block(&[("d0", 1)], &[]),
            root_record(2),
        ];
        let d = assemble_file(one, 3);
        assert_eq!(IndexFile::parse(&d).unwrap().files().len(), 200);
    }

    #[test]
    fn overlong_paths_are_refused_and_the_limit_itself_is_allowed() {
        let long = "a".repeat(MAX_PATH_LEN + 1);
        let d = IndexBuilder::new()
            .loose(&long, 116_444_736_000_000_000, 1, h(1))
            .build();
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("path longer than 512 bytes"), "{e}");
        assert!(e.len() < 200, "the error must not repeat the huge path");
        // Joined from two parts that are each short but together too long.
        let (x, y) = ("x".repeat(300), "y".repeat(300));
        let d = IndexBuilder::new()
            .loose(&format!("{x}/{y}"), 116_444_736_000_000_000, 1, h(1))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("path longer than"));
        // Exactly the limit passes.
        let ok = "a".repeat(MAX_PATH_LEN);
        let d = IndexBuilder::new()
            .loose(&ok, 116_444_736_000_000_000, 1, h(1))
            .build();
        assert_eq!(
            IndexFile::parse(&d).unwrap().files()[0].path.len(),
            MAX_PATH_LEN
        );
    }

    #[test]
    fn a_name_shared_by_many_entries_stops_at_the_first_long_path() {
        // 50 subfolders whose pointers all use the same 100 KB name: refused on the first one, without
        // building 50 huge strings.
        let huge = "n".repeat(100_000);
        let mut names = Vec::new();
        names.extend_from_slice(huge.as_bytes());
        names.push(0);
        let mut root = Vec::new();
        root.extend_from_slice(&50i32.to_le_bytes());
        root.extend_from_slice(&0i32.to_le_bytes());
        for i in 0..50i32 {
            root.extend_from_slice(&0u32.to_le_bytes());
            root.extend_from_slice(&(3 + i).to_le_bytes());
        }
        root.extend_from_slice(&names);
        let mut blocks = vec![Vec::new(), root, root_record(1)];
        for _ in 0..50 {
            blocks.push(folder_block(&[], &[]));
        }
        let d = assemble_file(blocks, 2);
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert!(e.contains("path longer than"), "{e}");
    }

    #[test]
    fn repeated_paths_are_refused_ignoring_case() {
        let t = 116_444_736_000_000_000;
        // exact repeat in one folder
        let d = IndexBuilder::new()
            .loose("x.bin", t, 1, h(1))
            .loose("x.bin", t, 1, h(2))
            .build();
        let e = IndexFile::parse(&d).unwrap_err().to_string();
        assert_eq!(e, "The index lists \"x.bin\" twice.");
        // differs only by letter case, in the file name
        let d = IndexBuilder::new()
            .loose("X.BIN", t, 1, h(1))
            .loose("x.bin", t, 1, h(2))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("twice"));
        // differs only by letter case, in a folder name
        let d = IndexBuilder::new()
            .loose("Data/a.bin", t, 1, h(1))
            .loose("data/A.bin", t, 1, h(2))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("twice"));
        // differs only by a letter whose lower-case forms differ but whose capital is one (NTFS folds
        // by capital letters: final and medial Greek sigma are one name there)
        let d = IndexBuilder::new()
            .loose("a\u{3c2}.bin", t, 1, h(1))
            .loose("a\u{3c3}.bin", t, 1, h(2))
            .build();
        assert!(IndexFile::parse(&d)
            .unwrap_err()
            .to_string()
            .contains("twice"));
        // a character with a several-letter capital is not folded to them (no false match)
        let d = IndexBuilder::new()
            .loose("\u{df}.bin", t, 1, h(1))
            .loose("ss.bin", t, 1, h(2))
            .build();
        assert_eq!(IndexFile::parse(&d).unwrap().files().len(), 2);
        // distinct names are fine, also with the same name in different folders
        let d = IndexBuilder::new()
            .loose("a/x.bin", t, 1, h(1))
            .loose("b/x.bin", t, 1, h(2))
            .loose("x.bin", t, 1, h(3))
            .build();
        assert_eq!(IndexFile::parse(&d).unwrap().files().len(), 3);
    }

    #[test]
    fn fuzz_mutations_never_panic() {
        // Deterministic byte-flip fuzz over a small valid index: every result must be Ok or Err, no panic.
        let d0 = IndexBuilder::new()
            .loose("a/b.bin", 116_444_736_000_000_000, 1, h(1))
            .loose("a/c/d.bin", 116_444_736_000_000_000, 1, h(2))
            .loose("e.bin", 116_444_736_000_000_000, 1, h(3))
            .build();
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..4000 {
            let mut d = d0.clone();
            let flips = 1 + (next() % 4) as usize;
            for _ in 0..flips {
                let pos = (next() as usize) % d.len();
                d[pos] = (next() & 0xff) as u8;
            }
            let _ = IndexFile::parse(&d);
        }
        // every truncation
        for n in 0..d0.len() {
            let _ = IndexFile::parse(&d0[..n]);
        }
    }

    #[test]
    fn real_layout_of_patch_index_vector() {
        // Hand-built copy of the first FileEntry of the real Patch.index (SPEC-A 10.2), checking the
        // 56-byte field layout (NameOffset, Flags, WriteTime, sizes, hash, reserved).
        let hash = parse_hash_hex("3bf19e6d1c39043fc36561aa059b05b901498c97").unwrap();
        let d = IndexBuilder::new()
            .file("Client.index", 1, 0x01D4_4EDD_9EEA_E47F, 1400, 1400, hash)
            .build();
        let idx = IndexFile::parse(&d).unwrap();
        let f = &idx.files()[0];
        assert_eq!(f.path, "Client.index");
        assert_eq!(f.unix_time(), (1_537_226_686, 151_999_900));
        assert_eq!(f.hash_hex(), "3bf19e6d1c39043fc36561aa059b05b901498c97");
        // the builder writes exactly one 56-byte entry plus the 8-byte header plus the name table
        let root = folder_block_off(&d, 1);
        let size = le_u64(&d, table_entry(&d, 1) + 8) as usize;
        assert_eq!(size, 8 + 56 + "Client.index\0".len());
        assert_eq!(le_u32(&d, root + 8 + 4), 1); // flags at entry offset 4
    }
}
