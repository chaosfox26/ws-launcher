//! Readiness check of a local mirror folder (SPEC-A 7.1, `MirrorState`).

use super::local::GENERATION;
use crate::layout;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Size of one `blocks.idx` entry (sha1[20], offset i64, size i32).
const IDX_ENTRY: u64 = 32;

/// `MirrorState` (SPEC-A 7.1): is `root` usable as a local mirror? Returns `(ready, note)`.
///
/// The notes are the exact texts the player sees, in this order of checks:
/// blank root `Not set`; no such folder `Folder is missing`; no `16042` folder, no `layouts` folder,
/// no `layouts/ClientData.layout` file (without the main archive's recipe no game can be built; the
/// installer needs ClientDataEN and LauncherData too and says so itself), no `blocks.pack` file, no `blocks.idx` file; otherwise `Ready`. The `blocks.idx` check is a
/// deliberate difference from the old C# launcher, which did not look for it: `LocalMirrorSource`
/// ignores `blocks.pack` when `blocks.idx` is missing, so a folder with only the pack used to show
/// `Ready` and then fail at the first block.
///
/// After those existence checks come cheap structural checks (they read a few bytes, never the pack), so
/// a damaged mirror is named when the folder is picked and not after the confirm: `blocks.idx` is at least
/// as long as its block count needs, the LAST entry of `blocks.idx` lies inside `blocks.pack` (a
/// truncated copy loses its tail), the two pointer files `16042/Patch.index.bin` and
/// `16042/Bootstrap.index.bin` are exactly 20 bytes, and `layouts/ClientData.layout` starts with the
/// layout header. An empty `blocks.idx` used to pass; it is damaged (no block count), and
/// `LocalMirrorSource::open` refuses it.
/// `root` is used as given, not trimmed, apart from the blank test.
pub fn mirror_state(root: &str) -> (bool, String) {
    if root.trim().is_empty() {
        return (false, "Not set".to_string());
    }
    let root = Path::new(root);
    if !root.is_dir() {
        return (false, "Folder is missing".to_string());
    }
    if !root.join("16042").is_dir() {
        return (false, "No 16042/ folder — this is not a mirror".to_string());
    }
    if !root.join("layouts").is_dir() {
        return (
            false,
            "No layouts/ — archives could not be rebuilt".to_string(),
        );
    }
    if !root.join("layouts").join("ClientData.layout").is_file() {
        return (
            false,
            "No layouts/ClientData.layout — the main game archive could not be rebuilt".to_string(),
        );
    }
    if !root.join("blocks.pack").is_file() {
        return (
            false,
            "No blocks.pack — metadata only, no file content".to_string(),
        );
    }
    if !root.join("blocks.idx").is_file() {
        return (
            false,
            "blocks.idx is missing, so blocks.pack cannot be used".to_string(),
        );
    }
    match structural_problem(root) {
        Some(note) => (false, note),
        None => (true, "Ready".to_string()),
    }
}

/// The first structural problem of a mirror whose files all exist, as the note the player sees.
fn structural_problem(root: &Path) -> Option<String> {
    if let Some(note) = idx_problem(&root.join("blocks.idx"), &root.join("blocks.pack")) {
        return Some(note);
    }
    for name in ["Patch.index", "Bootstrap.index"] {
        let p = root.join(GENERATION).join(format!("{name}.bin"));
        match std::fs::metadata(&p) {
            Ok(m) if m.is_file() && m.len() == 20 => {}
            Ok(m) if m.is_file() => {
                return Some(format!(
                    "{GENERATION}/{name}.bin is {} bytes, not 20 — the mirror is damaged",
                    m.len()
                ))
            }
            _ => {
                return Some(format!(
                    "{GENERATION}/{name}.bin is missing — the mirror is incomplete"
                ))
            }
        }
    }
    let lp = root.join("layouts").join("ClientData.layout");
    let mut head = [0u8; 16];
    match File::open(&lp).and_then(|mut f| f.read_exact(&mut head)) {
        Ok(()) => {
            if layout::parse_header(&head).is_err() {
                return Some(
                    "layouts/ClientData.layout is damaged — the main game archive could not be rebuilt"
                        .to_string(),
                );
            }
        }
        Err(e) => {
            return Some(format!(
                "layouts/ClientData.layout cannot be read ({e}) — the main game archive could not be rebuilt"
            ))
        }
    }
    None
}

/// `blocks.idx` must hold its block count and all the entries that count promises, and its last entry
/// must end inside `blocks.pack`.
fn idx_problem(idx_path: &Path, pack_path: &Path) -> Option<String> {
    let read_failed = |what: &str, e: std::io::Error| format!("Could not read {what}: {e}");
    let mut idx = match File::open(idx_path) {
        Ok(f) => f,
        Err(e) => return Some(read_failed("blocks.idx", e)),
    };
    let idx_len = match idx.metadata() {
        Ok(m) => m.len(),
        Err(e) => return Some(read_failed("blocks.idx", e)),
    };
    let mut count_bytes = [0u8; 4];
    if idx_len < 4 || idx.read_exact(&mut count_bytes).is_err() {
        return Some("blocks.idx is damaged (too short to hold a block count)".to_string());
    }
    let count = i32::from_le_bytes(count_bytes);
    if count < 0 {
        return Some("blocks.idx is damaged (negative block count)".to_string());
    }
    let need = u64::from(count as u32) * IDX_ENTRY + 4;
    if idx_len < need {
        return Some(format!(
            "blocks.idx is damaged ({idx_len} bytes, but its {count} blocks need {need})"
        ));
    }
    if count == 0 {
        return None;
    }
    let mut last = [0u8; IDX_ENTRY as usize];
    let at = 4 + (u64::from(count as u32) - 1) * IDX_ENTRY;
    if let Err(e) = idx
        .seek(SeekFrom::Start(at))
        .and_then(|_| idx.read_exact(&mut last))
    {
        return Some(read_failed("blocks.idx", e));
    }
    let offset = i64::from_le_bytes(last[20..28].try_into().expect("8 bytes"));
    let size = i32::from_le_bytes(last[28..32].try_into().expect("4 bytes"));
    let pack_len = match std::fs::metadata(pack_path) {
        Ok(m) => m.len(),
        Err(e) => return Some(read_failed("blocks.pack", e)),
    };
    let end = (offset >= 0 && size >= 0).then(|| offset as u64 + size as u64);
    match end {
        Some(end) if end <= pack_len => None,
        _ => Some(format!(
            "blocks.pack is {pack_len} bytes, too short for blocks.idx (cut off or incomplete) — copy it again"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn state(p: &Path) -> (bool, String) {
        mirror_state(p.to_str().unwrap())
    }

    /// A layout header that passes `parse_header`: magic, total size 0, no block records.
    fn layout_header() -> Vec<u8> {
        let mut v = b"NXLY".to_vec();
        v.extend_from_slice(&0u64.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v
    }

    /// A `blocks.idx` holding `count` entries; the last one is (offset, size).
    fn idx_with(count: i32, last: (i64, i32)) -> Vec<u8> {
        let mut v = count.to_le_bytes().to_vec();
        for k in 0..count.max(0) {
            let mut e = [k as u8; 32];
            let (off, size) = if k == count - 1 { last } else { (0, 0) };
            e[20..28].copy_from_slice(&off.to_le_bytes());
            e[28..32].copy_from_slice(&size.to_le_bytes());
            v.extend_from_slice(&e);
        }
        v
    }

    /// Every part a ready mirror has, structurally sound: a 100 byte pack with 2 blocks, both pointers,
    /// a ClientData layout header.
    fn good_mirror(root: &Path) {
        fs::create_dir_all(root.join("16042")).unwrap();
        fs::create_dir_all(root.join("layouts")).unwrap();
        fs::write(root.join("layouts/ClientData.layout"), layout_header()).unwrap();
        fs::write(root.join("blocks.pack"), vec![0u8; 100]).unwrap();
        fs::write(root.join("blocks.idx"), idx_with(2, (60, 40))).unwrap();
        fs::write(root.join("16042/Patch.index.bin"), [1u8; 20]).unwrap();
        fs::write(root.join("16042/Bootstrap.index.bin"), [2u8; 20]).unwrap();
    }

    #[test]
    fn blank_and_missing() {
        assert_eq!(mirror_state(""), (false, "Not set".to_string()));
        assert_eq!(mirror_state("  \t"), (false, "Not set".to_string()));
        let t = tempfile::tempdir().unwrap();
        assert_eq!(
            state(&t.path().join("nope")),
            (false, "Folder is missing".to_string())
        );
        // A file where the folder should be.
        fs::write(t.path().join("f"), b"x").unwrap();
        assert_eq!(
            state(&t.path().join("f")),
            (false, "Folder is missing".to_string())
        );
    }

    #[test]
    fn each_missing_part_has_its_note_in_order() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        assert_eq!(
            state(root),
            (false, "No 16042/ folder — this is not a mirror".to_string())
        );
        fs::create_dir(root.join("16042")).unwrap();
        assert_eq!(
            state(root),
            (
                false,
                "No layouts/ — archives could not be rebuilt".to_string()
            )
        );
        fs::create_dir(root.join("layouts")).unwrap();
        assert_eq!(
            state(root),
            (
                false,
                "No layouts/ClientData.layout — the main game archive could not be rebuilt"
                    .to_string()
            )
        );
        // A folder is not a layout file.
        fs::create_dir(root.join("layouts").join("ClientData.layout")).unwrap();
        assert!(!state(root).0);
        fs::remove_dir(root.join("layouts").join("ClientData.layout")).unwrap();
        fs::write(
            root.join("layouts").join("ClientData.layout"),
            layout_header(),
        )
        .unwrap();
        assert_eq!(
            state(root),
            (
                false,
                "No blocks.pack — metadata only, no file content".to_string()
            )
        );
        // blocks.pack must be a file, not a folder.
        fs::create_dir(root.join("blocks.pack")).unwrap();
        assert!(!state(root).0);
        fs::remove_dir(root.join("blocks.pack")).unwrap();
        fs::write(root.join("blocks.pack"), vec![0u8; 100]).unwrap();
        fs::write(root.join("blocks.idx"), idx_with(2, (60, 40))).unwrap();
        fs::write(root.join("16042/Patch.index.bin"), [1u8; 20]).unwrap();
        fs::write(root.join("16042/Bootstrap.index.bin"), [2u8; 20]).unwrap();
        assert_eq!(state(root), (true, "Ready".to_string()));
    }

    #[test]
    fn not_ready_without_blocks_idx() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        fs::remove_file(t.path().join("blocks.idx")).unwrap();
        assert_eq!(
            state(t.path()),
            (
                false,
                "blocks.idx is missing, so blocks.pack cannot be used".to_string()
            )
        );
        // A sound blocks.idx makes it ready again.
        fs::write(t.path().join("blocks.idx"), idx_with(0, (0, 0))).unwrap();
        assert_eq!(state(t.path()), (true, "Ready".to_string()));
        // blocks.idx must be a file, not a folder.
        fs::remove_file(t.path().join("blocks.idx")).unwrap();
        fs::create_dir(t.path().join("blocks.idx")).unwrap();
        assert!(!state(t.path()).0);
    }

    #[test]
    fn layouts_and_16042_must_be_folders() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("16042"), b"x").unwrap();
        assert_eq!(state(t.path()).1, "No 16042/ folder — this is not a mirror");
    }

    #[test]
    fn a_sound_mirror_is_ready() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        assert_eq!(state(t.path()), (true, "Ready".to_string()));
    }

    #[test]
    fn an_empty_or_cut_blocks_idx_is_damaged() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        let idx = t.path().join("blocks.idx");
        // Used to count as Ready: no block count at all.
        fs::write(&idx, b"").unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("blocks.idx is damaged"), "{note}");
        fs::write(&idx, [1u8, 0, 0]).unwrap();
        assert!(!state(t.path()).0);
        // Says 2 blocks, holds 1.
        let mut cut = idx_with(2, (60, 40));
        cut.truncate(4 + 32);
        fs::write(&idx, cut).unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("its 2 blocks need 68"), "{note}");
        // Negative count.
        fs::write(&idx, (-1i32).to_le_bytes()).unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("negative"), "{note}");
    }

    #[test]
    fn a_pack_shorter_than_its_last_entry_is_damaged() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        // The last entry ends at 100: one byte less and it is out.
        fs::write(t.path().join("blocks.pack"), vec![0u8; 99]).unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("blocks.pack is 99 bytes"), "{note}");
        // Exactly long enough again.
        fs::write(t.path().join("blocks.pack"), vec![0u8; 100]).unwrap();
        assert!(state(t.path()).0);
        // A last entry with a negative size or offset is also outside.
        fs::write(t.path().join("blocks.idx"), idx_with(2, (60, -1))).unwrap();
        assert!(!state(t.path()).0);
        fs::write(t.path().join("blocks.idx"), idx_with(2, (-5, 10))).unwrap();
        assert!(!state(t.path()).0);
    }

    #[test]
    fn a_missing_or_wrong_sized_pointer_file_is_named() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        for name in ["Patch.index", "Bootstrap.index"] {
            let p = t.path().join("16042").join(format!("{name}.bin"));
            let keep = fs::read(&p).unwrap();
            fs::remove_file(&p).unwrap();
            let (ok, note) = state(t.path());
            assert!(
                !ok && note.contains(&format!("16042/{name}.bin is missing")),
                "{note}"
            );
            fs::write(&p, [0u8; 19]).unwrap();
            let (ok, note) = state(t.path());
            assert!(!ok && note.contains("is 19 bytes, not 20"), "{note}");
            fs::write(&p, [0u8; 21]).unwrap();
            assert!(!state(t.path()).0);
            fs::write(&p, keep).unwrap();
            assert!(state(t.path()).0);
        }
    }

    #[test]
    fn a_damaged_client_data_layout_is_named() {
        let t = tempfile::tempdir().unwrap();
        good_mirror(t.path());
        let lp = t.path().join("layouts/ClientData.layout");
        // Too short, then the wrong magic.
        fs::write(&lp, b"NXLY").unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("layouts/ClientData.layout"), "{note}");
        let mut bad = layout_header();
        bad[0] = b'X';
        fs::write(&lp, bad).unwrap();
        let (ok, note) = state(t.path());
        assert!(!ok && note.contains("is damaged"), "{note}");
        fs::write(&lp, layout_header()).unwrap();
        assert!(state(t.path()).0);
    }
}
