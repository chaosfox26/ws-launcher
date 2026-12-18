//! NXLY layout reader and `.archive` assembler (SPEC-A 7.3).
//!
//! A layout is a recipe for one `.archive`: literal byte runs interleaved with references to content
//! blocks (SHA-1 plus how many leading bytes to take). Assembly streams everything to the output through
//! a 4 MiB buffered writer; block bytes are copied straight from the provider (the pack file, read through the mirror
//! source), never buffered whole.

use crate::progress::CancelToken;
use crate::{Error, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

pub const MAGIC: &[u8; 4] = b"NXLY";
const HEADER_LEN: usize = 16;
const TAG_LITERAL: u8 = 0;
const TAG_BLOCK: u8 = 1;
const TAG_END: u8 = 2;
/// Output buffer size (SPEC-A 7.3: 4 MiB).
pub const WRITE_BUFFER: usize = 4 * 1024 * 1024;

/// Where block bytes come from. Implemented by `LocalMirrorSource`; tests use small in-memory maps.
pub trait BlockProvider: Sync {
    /// Write exactly the first `size` bytes of the block whose SHA-1 is `hash` to `out`. A missing block,
    /// or a block shorter than `size`, is an error. Must not buffer the whole block.
    fn copy_block_prefix(&self, hash: &[u8; 20], size: u64, out: &mut dyn Write) -> Result<()>;
}

/// The 16-byte layout header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutHeader {
    /// Size of the finished archive in bytes.
    pub total_size: u64,
    /// Number of tag-1 (block) records.
    pub ref_count: u32,
}

/// Validate and read the header (magic `NXLY`, total_size u64, ref_count u32).
pub fn parse_header(layout: &[u8]) -> Result<LayoutHeader> {
    if layout.len() < HEADER_LEN {
        return Err(Error::msg("The layout file is too short."));
    }
    if &layout[0..4] != MAGIC {
        return Err(Error::msg("The layout file does not start with NXLY."));
    }
    let mut t = [0u8; 8];
    t.copy_from_slice(&layout[4..12]);
    let mut r = [0u8; 4];
    r.copy_from_slice(&layout[12..16]);
    Ok(LayoutHeader {
        total_size: u64::from_le_bytes(t),
        ref_count: u32::from_le_bytes(r),
    })
}

/// Stream the archive described by `layout` into `out`. Returns the number of bytes written.
/// Checks `cancel` before every record. Validation (beyond the C#): magic, tags 0/1/2 only, no negative
/// lengths, literal lengths inside the layout, block shorter than `size`, final length == `total_size`,
/// number of block records == `ref_count`. The header's `total_size` and `ref_count` are also upper
/// limits checked before each write, so a lying layout stops at the limit instead of at the end.
pub fn assemble_to_writer(
    layout: &[u8],
    blocks: &dyn BlockProvider,
    out: &mut dyn Write,
    cancel: &CancelToken,
) -> Result<u64> {
    let header = parse_header(layout)?;
    let mut pos = HEADER_LEN;
    let mut written: u64 = 0;
    let mut refs: u64 = 0;
    loop {
        cancel.check()?;
        // End of file also ends the layout (the C# does the same); the length checks below catch truncation.
        let Some(&tag) = layout.get(pos) else { break };
        pos += 1;
        match tag {
            TAG_END => break,
            TAG_LITERAL => {
                let len =
                    read_i32(layout, pos).ok_or_else(|| Error::msg("The layout ends early."))?;
                pos += 4;
                if len < 0 {
                    return Err(Error::msg("The layout has a negative literal length."));
                }
                let len = len as usize;
                let end = pos.checked_add(len).filter(|&e| e <= layout.len());
                let Some(end) = end else {
                    return Err(Error::msg("The layout ends early."));
                };
                // Check the size BEFORE writing: a layout that claims more than its header says must
                // not get to fill the drive first (audit formats-3).
                check_room(written, len as u64, header.total_size)?;
                out.write_all(&layout[pos..end])?;
                pos = end;
                written = add(written, len as u64)?;
            }
            TAG_BLOCK => {
                if layout.len() < pos + 24 {
                    return Err(Error::msg("The layout ends early."));
                }
                let mut hash = [0u8; 20];
                hash.copy_from_slice(&layout[pos..pos + 20]);
                let size = read_i32(layout, pos + 20).unwrap_or(0);
                pos += 24;
                if size < 0 {
                    return Err(Error::msg("The layout has a negative block size."));
                }
                // Both limits come from the header and are checked before any byte of this record is
                // written (audit formats-3).
                if refs >= header.ref_count as u64 {
                    return Err(Error::msg(format!(
                        "The layout has more block records than its header says ({}).",
                        header.ref_count
                    )));
                }
                check_room(written, size as u64, header.total_size)?;
                blocks.copy_block_prefix(&hash, size as u64, out)?;
                written = add(written, size as u64)?;
                refs += 1;
            }
            other => {
                return Err(Error::msg(format!(
                    "The layout has an unknown record tag {other} at offset {}.",
                    pos - 1
                )))
            }
        }
    }
    if written != header.total_size {
        return Err(Error::msg(format!(
            "The rebuilt archive would be {written} bytes but the layout says {}.",
            header.total_size
        )));
    }
    if refs != header.ref_count as u64 {
        return Err(Error::msg(format!(
            "The layout has {refs} block records but its header says {}.",
            header.ref_count
        )));
    }
    Ok(written)
}

/// Assemble the archive at `out_path` (parent folders are created, an existing file is truncated).
/// On error the partly written file is left in place (nothing is cleaned up, as in the C#).
pub fn assemble(
    layout: &[u8],
    blocks: &dyn BlockProvider,
    out_path: &Path,
    cancel: &CancelToken,
) -> Result<u64> {
    parse_header(layout)?;
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(out_path)
        .map_err(|e| Error::msg(format!("Could not create {}: {e}", out_path.display())))?;
    let mut w = BufWriter::with_capacity(WRITE_BUFFER, file);
    let n = assemble_to_writer(layout, blocks, &mut w, cancel)?;
    w.flush().map_err(|e| {
        Error::msg(format!(
            "Could not finish writing {}: {e}",
            out_path.display()
        ))
    })?;
    Ok(n)
}

fn read_i32(b: &[u8], at: usize) -> Option<i32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Refuse a write that would take the output past the size the layout's header promised.
fn check_room(written: u64, len: u64, total_size: u64) -> Result<()> {
    match written.checked_add(len) {
        Some(end) if end <= total_size => Ok(()),
        _ => Err(Error::msg(format!(
            "The rebuilt archive would be bigger than the {total_size} bytes the layout says."
        ))),
    }
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| Error::msg("The rebuilt archive is too large."))
}

/// Builder for synthetic layouts (tests of this and other crates).
#[cfg(any(test, feature = "testutil"))]
pub mod testutil {
    use super::*;

    /// Collects records and writes an NXLY file whose header matches them.
    #[derive(Default)]
    pub struct LayoutBuilder {
        body: Vec<u8>,
        total: u64,
        refs: u32,
    }

    impl LayoutBuilder {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn literal(mut self, bytes: &[u8]) -> Self {
            self.body.push(TAG_LITERAL);
            self.body
                .extend_from_slice(&(bytes.len() as i32).to_le_bytes());
            self.body.extend_from_slice(bytes);
            self.total += bytes.len() as u64;
            self
        }
        pub fn block(mut self, hash: [u8; 20], size: u32) -> Self {
            self.body.push(TAG_BLOCK);
            self.body.extend_from_slice(&hash);
            self.body.extend_from_slice(&(size as i32).to_le_bytes());
            self.total += size as u64;
            self.refs += 1;
            self
        }
        /// Header + records + end tag.
        pub fn build(&self) -> Vec<u8> {
            self.build_with(self.total, self.refs, true)
        }
        /// Same with a forged header (for failure tests) and optional end tag.
        pub fn build_with(&self, total: u64, refs: u32, end_tag: bool) -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(MAGIC);
            v.extend_from_slice(&total.to_le_bytes());
            v.extend_from_slice(&refs.to_le_bytes());
            v.extend_from_slice(&self.body);
            if end_tag {
                v.push(TAG_END);
            }
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::LayoutBuilder;
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MapBlocks(HashMap<[u8; 20], Vec<u8>>);
    impl BlockProvider for MapBlocks {
        fn copy_block_prefix(&self, hash: &[u8; 20], size: u64, out: &mut dyn Write) -> Result<()> {
            let b = self
                .0
                .get(hash)
                .ok_or_else(|| Error::msg("missing block"))?;
            if (b.len() as u64) < size {
                return Err(Error::msg("block shorter than the layout says"));
            }
            out.write_all(&b[..size as usize])?;
            Ok(())
        }
    }

    fn blocks() -> MapBlocks {
        let mut m = HashMap::new();
        m.insert([1u8; 20], b"AAAAAAAAAA".to_vec());
        m.insert([2u8; 20], b"0123456789abcdef".to_vec());
        MapBlocks(m)
    }

    fn run(layout: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        assemble_to_writer(layout, &blocks(), &mut out, &CancelToken::new())?;
        Ok(out)
    }

    fn msg(r: Result<Vec<u8>>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn assembles_literals_and_block_prefixes() {
        let l = LayoutBuilder::new()
            .literal(b"HEAD")
            .block([1; 20], 10)
            .literal(b"--")
            .block([2; 20], 4) // only the first 4 bytes of a longer block
            .literal(b"")
            .literal(b"TAIL")
            .build();
        assert_eq!(run(&l).unwrap(), b"HEADAAAAAAAAAA--0123TAIL");
    }

    #[test]
    fn header_fields_parse() {
        let l = LayoutBuilder::new()
            .literal(b"xy")
            .block([1; 20], 3)
            .build();
        assert_eq!(
            parse_header(&l).unwrap(),
            LayoutHeader {
                total_size: 5,
                ref_count: 1
            }
        );
    }

    #[test]
    fn spec_vector_header_bytes() {
        // SPEC-A 10.3: "NXLY", total 730952, ref_count 56
        let mut v = b"NXLY".to_vec();
        v.extend_from_slice(&730_952u64.to_le_bytes());
        v.extend_from_slice(&56u32.to_le_bytes());
        assert_eq!(&v[4..12], &[0x48, 0x27, 0x0b, 0, 0, 0, 0, 0]);
        assert_eq!(
            parse_header(&v).unwrap(),
            LayoutHeader {
                total_size: 730_952,
                ref_count: 56
            }
        );
    }

    #[test]
    fn empty_layout_is_valid() {
        let l = LayoutBuilder::new().build();
        assert!(run(&l).unwrap().is_empty());
    }

    #[test]
    fn eof_without_end_tag_is_accepted_when_lengths_match() {
        let l = LayoutBuilder::new().literal(b"abc").build_with(3, 0, false);
        assert_eq!(run(&l).unwrap(), b"abc");
    }

    #[test]
    fn rejects_bad_magic_and_short_header() {
        assert!(msg(run(b"")).contains("too short"));
        assert!(msg(run(&[0u8; 15])).contains("too short"));
        let mut l = LayoutBuilder::new().build();
        l[0] = b'Z';
        assert!(msg(run(&l)).contains("NXLY"));
    }

    #[test]
    fn rejects_unknown_tags() {
        let mut l = LayoutBuilder::new().literal(b"abc").build();
        l.insert(HEADER_LEN, 7); // tag 7 before the first record
        let e = msg(run(&l));
        assert!(e.contains("unknown record tag 7"), "{e}");
        // the C# treats every non-0/non-2 tag as a block; we do not
        let mut l = LayoutBuilder::new().build();
        l.insert(HEADER_LEN, 3);
        assert!(run(&l).is_err());
    }

    #[test]
    fn rejects_negative_and_overlong_literals() {
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(0);
        l.extend_from_slice(&(-1i32).to_le_bytes());
        assert!(msg(run(&l)).contains("negative literal"));
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(0);
        l.extend_from_slice(&1000i32.to_le_bytes());
        l.extend_from_slice(b"short");
        assert!(msg(run(&l)).contains("ends early"));
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(0);
        l.extend_from_slice(&i32::MAX.to_le_bytes());
        assert!(msg(run(&l)).contains("ends early"));
        // truncated before the length
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(0);
        l.extend_from_slice(&[1, 2]);
        assert!(msg(run(&l)).contains("ends early"));
    }

    #[test]
    fn rejects_truncated_and_negative_block_records() {
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(1);
        l.extend_from_slice(&[1u8; 10]);
        assert!(msg(run(&l)).contains("ends early"));
        let mut l = LayoutBuilder::new().build_with(0, 0, false);
        l.push(1);
        l.extend_from_slice(&[1u8; 20]);
        l.extend_from_slice(&(-4i32).to_le_bytes());
        assert!(msg(run(&l)).contains("negative block size"));
    }

    #[test]
    fn block_errors_propagate() {
        // missing hash
        let l = LayoutBuilder::new().block([9; 20], 1).build();
        assert!(msg(run(&l)).contains("missing block"));
        // block shorter than the record says
        let l = LayoutBuilder::new().block([1; 20], 11).build();
        assert!(msg(run(&l)).contains("shorter"));
    }

    #[test]
    fn rejects_length_and_refcount_mismatch() {
        let b = LayoutBuilder::new().literal(b"abc").block([1; 20], 10);
        let e = msg(run(&b.build_with(14, 1, true)));
        assert!(e.contains("13 bytes but the layout says 14"), "{e}");
        let e = msg(run(&b.build_with(13, 2, true)));
        assert!(e.contains("1 block records but its header says 2"), "{e}");
        assert!(run(&b.build_with(13, 1, true)).is_ok());
    }

    /// A provider that counts calls and writes real bytes, to prove nothing is written past a limit.
    struct Counting(AtomicUsize);
    impl BlockProvider for Counting {
        fn copy_block_prefix(&self, _: &[u8; 20], size: u64, out: &mut dyn Write) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            out.write_all(&vec![0u8; size as usize])?;
            Ok(())
        }
    }

    #[test]
    fn a_literal_past_the_header_total_is_refused_before_it_is_written() {
        // Header says 3 bytes; the records carry 3 + 100.
        let l = LayoutBuilder::new()
            .literal(b"abc")
            .literal(&[7u8; 100])
            .build_with(3, 0, true);
        let mut out = Vec::new();
        let e = assemble_to_writer(&l, &blocks_zero(), &mut out, &CancelToken::new())
            .unwrap_err()
            .to_string();
        assert!(e.contains("bigger than the 3 bytes"), "{e}");
        assert_eq!(
            out, b"abc",
            "the oversized literal must not be written at all"
        );
    }

    #[test]
    fn a_block_past_the_header_total_never_reaches_the_provider() {
        // One block record of 1 GiB under a header that says 10 bytes: nothing may be copied.
        let l = LayoutBuilder::new()
            .block([1; 20], 1 << 30)
            .build_with(10, 1, true);
        let p = Counting(AtomicUsize::new(0));
        let mut out = Vec::new();
        let e = assemble_to_writer(&l, &p, &mut out, &CancelToken::new())
            .unwrap_err()
            .to_string();
        assert!(e.contains("bigger than the 10 bytes"), "{e}");
        assert_eq!(p.0.load(Ordering::SeqCst), 0);
        assert!(out.is_empty());
    }

    #[test]
    fn more_block_records_than_the_header_counts_are_refused_before_the_copy() {
        let l = LayoutBuilder::new()
            .block([1; 20], 2)
            .block([1; 20], 2)
            .build_with(4, 1, true);
        let p = Counting(AtomicUsize::new(0));
        let mut out = Vec::new();
        let e = assemble_to_writer(&l, &p, &mut out, &CancelToken::new())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("more block records than its header says (1)"),
            "{e}"
        );
        assert_eq!(
            p.0.load(Ordering::SeqCst),
            1,
            "only the first record is copied"
        );
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn check_room_does_not_overflow() {
        assert!(check_room(u64::MAX, 1, u64::MAX).is_err());
        assert!(check_room(5, 5, 10).is_ok());
        assert!(check_room(5, 6, 10).is_err());
    }

    #[test]
    fn cancel_is_checked_between_records() {
        struct Cancelling<'a>(&'a CancelToken, AtomicUsize);
        impl BlockProvider for Cancelling<'_> {
            fn copy_block_prefix(
                &self,
                _: &[u8; 20],
                size: u64,
                out: &mut dyn Write,
            ) -> Result<()> {
                out.write_all(&vec![0u8; size as usize])?;
                if self.1.fetch_add(1, Ordering::SeqCst) == 1 {
                    self.0.cancel(); // cancel while the second block is being copied
                }
                Ok(())
            }
        }
        let l = LayoutBuilder::new()
            .block([1; 20], 1)
            .block([1; 20], 1)
            .block([1; 20], 1)
            .block([1; 20], 1)
            .build();
        let tok = CancelToken::new();
        let p = Cancelling(&tok, AtomicUsize::new(0));
        let mut out = Vec::new();
        let e = assemble_to_writer(&l, &p, &mut out, &tok).unwrap_err();
        assert!(e.is_cancelled());
        assert_eq!(
            p.1.load(Ordering::SeqCst),
            2,
            "no record after the cancel was processed"
        );
        // already cancelled: nothing is written at all
        let mut out = Vec::new();
        assert!(assemble_to_writer(&l, &blocks_zero(), &mut out, &tok)
            .unwrap_err()
            .is_cancelled());
        assert!(out.is_empty());
    }

    fn blocks_zero() -> MapBlocks {
        MapBlocks(HashMap::new())
    }

    #[test]
    fn assemble_writes_file_and_creates_parents() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("Patch/sub/Out.archive");
        let l = LayoutBuilder::new()
            .literal(b"HEAD")
            .block([1; 20], 10)
            .literal(b"T")
            .build();
        let n = assemble(&l, &blocks(), &out, &CancelToken::new()).unwrap();
        assert_eq!(n, 15);
        assert_eq!(std::fs::read(&out).unwrap(), b"HEADAAAAAAAAAAT");
        // truncates an existing longer file
        std::fs::write(&out, vec![7u8; 100]).unwrap();
        assemble(&l, &blocks(), &out, &CancelToken::new()).unwrap();
        assert_eq!(std::fs::metadata(&out).unwrap().len(), 15);
    }

    #[test]
    fn assemble_bad_header_creates_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("x.archive");
        assert!(assemble(b"nope", &blocks(), &out, &CancelToken::new()).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn large_output_crosses_the_buffer_size() {
        // blocks bigger than the 4 MiB buffer must still stream correctly
        let big: Vec<u8> = (0..(WRITE_BUFFER + 12_345))
            .map(|i| (i % 251) as u8)
            .collect();
        let mut m = HashMap::new();
        m.insert([5u8; 20], big.clone());
        let b = MapBlocks(m);
        let l = LayoutBuilder::new()
            .literal(b"x")
            .block([5; 20], big.len() as u32)
            .literal(b"y")
            .build();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("big.archive");
        assemble(&l, &b, &out, &CancelToken::new()).unwrap();
        let got = std::fs::read(&out).unwrap();
        assert_eq!(got.len(), big.len() + 2);
        assert_eq!(got[0], b'x');
        assert_eq!(&got[1..got.len() - 1], &big[..]);
        assert_eq!(*got.last().unwrap(), b'y');
    }
}
