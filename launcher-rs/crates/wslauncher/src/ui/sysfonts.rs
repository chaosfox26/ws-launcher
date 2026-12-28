//! System fonts as the last fallback (ui-render-4).
//!
//! The embedded Noto fonts cover Latin, Greek and Cyrillic. A folder called after a game in Chinese,
//! Japanese, Korean, Arabic, Hebrew, Thai or Hindi showed as empty boxes, in the game folder row and in the
//! Install confirm. egui's `system_fonts` feature would find these fonts for us, but it needs a crate that
//! is not in this build, so the launcher looks in the usual font folders for a few well-known files itself.
//! Each script group takes the first file it finds; a machine that has none keeps the boxes, as before.

use eframe::egui::{FontData, FontDefinitions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One script group and the font files that cover it, best first. File names are compared without regard
/// to letter case, and are looked for in the system font folders (any sub-folder, a few levels deep).
const GROUPS: &[(&str, &[&str])] = &[
    // Chinese, Japanese (Han, kana); Noto CJK also covers Hangul
    (
        "cjk",
        &[
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKsc-Regular.otf",
            "NotoSansCJKjp-Regular.otf",
            "SourceHanSansSC-Regular.otf",
            "DroidSansFallbackFull.ttf",
            "wqy-microhei.ttc",
            "wqy-zenhei.ttc",
            "msyh.ttc",
            "YuGothR.ttc",
            "meiryo.ttc",
            "msjh.ttc",
            "simsun.ttc",
            "msgothic.ttc",
            "Hiragino Sans GB.ttc",
            "STHeiti Medium.ttc",
        ],
    ),
    (
        "korean",
        &[
            "malgun.ttf",
            "NanumGothic.ttf",
            "gulim.ttc",
            "AppleSDGothicNeo.ttc",
        ],
    ),
    (
        "arabic",
        &[
            "NotoSansArabic-Regular.ttf",
            "DejaVuSans.ttf",
            "segoeui.ttf",
            "tahoma.ttf",
            "arial.ttf",
            "SFArabic.ttf",
        ],
    ),
    (
        "hebrew",
        &[
            "NotoSansHebrew-Regular.ttf",
            "DejaVuSans.ttf",
            "segoeui.ttf",
            "tahoma.ttf",
            "arial.ttf",
            "SFHebrew.ttf",
        ],
    ),
    (
        "thai",
        &[
            "NotoSansThai-Regular.ttf",
            "Garuda.ttf",
            "Loma.ttf",
            "LeelawUI.ttf",
            "Thonburi.ttc",
            "tahoma.ttf",
        ],
    ),
    (
        "devanagari",
        &[
            "NotoSansDevanagari-Regular.ttf",
            "Lohit-Devanagari.ttf",
            "Nirmala.ttf",
            "mangal.ttf",
            "Kohinoor.ttc",
            "ITFDevanagari.ttc",
        ],
    ),
];

/// How deep below a font folder to look, and how many entries to look at in all (a font folder is a
/// few thousand files at most; the cap only stops a runaway tree).
const MAX_DEPTH: usize = 4;
const MAX_ENTRIES: usize = 50_000;
/// A font file bigger than this is not read (the biggest real CJK collections are about 25 MB).
const MAX_FONT_BYTES: u64 = 96 * 1024 * 1024;

/// The folders system fonts live in.
pub fn system_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        let win = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        return vec![win.join("Fonts")];
    }
    if cfg!(target_os = "macos") {
        let mut roots = vec![
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/Library/Fonts"),
        ];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            roots.push(home.join("Library/Fonts"));
        }
        return roots;
    }
    let mut roots = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".local/share/fonts"));
        roots.push(home.join(".fonts"));
    }
    roots
}

/// Walk the roots once and pick, for each script group, the best candidate file that exists. Earlier
/// roots win for the same file name. Symbolic links to folders are not followed.
pub fn find_fonts(roots: &[PathBuf]) -> Vec<(&'static str, PathBuf)> {
    let wanted: Vec<String> = GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter().map(|n| n.to_lowercase()))
        .collect();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    let mut entries = 0usize;
    'roots: for root in roots {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                entries += 1;
                if entries > MAX_ENTRIES {
                    break 'roots;
                }
                let path = entry.path();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if wanted.contains(&name) && (kind.is_file() || path.is_file()) {
                    seen.entry(name).or_insert(path);
                }
            }
        }
    }
    let mut out: Vec<(&'static str, PathBuf)> = Vec::new();
    for (group, names) in GROUPS {
        let best = names
            .iter()
            .find_map(|n| seen.get(&n.to_lowercase()))
            .cloned();
        if let Some(path) = best {
            // one file can serve two groups (DejaVu Sans covers Arabic and Hebrew): load it once
            if !out.iter().any(|(_, p)| *p == path) {
                out.push((group, path));
            }
        }
    }
    out
}

/// Add these fonts behind everything else in every family, so they only draw what the Noto and egui
/// fonts cannot.
pub fn add_as_last_fallback(fonts: &mut FontDefinitions, extra: Vec<(String, FontData)>) {
    for (name, data) in extra {
        fonts.font_data.insert(name.clone(), Arc::new(data));
        for chain in fonts.families.values_mut() {
            if !chain.contains(&name) {
                chain.push(name.clone());
            }
        }
    }
}

/// Look for system fonts and add the ones found. Returns the files that were loaded.
pub fn install(fonts: &mut FontDefinitions) -> Vec<PathBuf> {
    install_from(fonts, &system_roots())
}

fn install_from(fonts: &mut FontDefinitions, roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut loaded = Vec::new();
    let mut extra = Vec::new();
    for (group, path) in find_fonts(roots) {
        match read_font(&path) {
            Ok(bytes) => {
                extra.push((format!("system-{group}"), FontData::from_owned(bytes)));
                loaded.push(path);
            }
            Err(why) => eprintln!("Could not use the system font {}: {why}", path.display()),
        }
    }
    add_as_last_fallback(fonts, extra);
    loaded
}

fn read_font(path: &Path) -> std::io::Result<Vec<u8>> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_FONT_BYTES {
        return Err(std::io::Error::other("the file is too big"));
    }
    std::fs::read(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, FontFamily, FontId};

    fn put(root: &Path, rel: &str) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"not a real font").unwrap();
        p
    }

    #[test]
    fn the_best_file_of_each_group_is_found_in_any_subfolder_whatever_the_letter_case() {
        let d = tempfile::tempdir().unwrap();
        let cjk = put(d.path(), "noto-cjk/NOTOSANSCJK-REGULAR.TTC");
        put(d.path(), "truetype/wqy/wqy-microhei.ttc"); // a worse CJK choice: ignored
        let thai = put(d.path(), "a/b/c/NotoSansThai-Regular.ttf");
        put(d.path(), "unrelated/Other.ttf");
        let found = find_fonts(&[d.path().to_path_buf()]);
        assert_eq!(
            found,
            vec![("cjk", cjk), ("thai", thai)],
            "one file per group, best first, nothing else"
        );
    }

    #[test]
    fn one_file_that_serves_two_groups_is_loaded_once() {
        let d = tempfile::tempdir().unwrap();
        let dejavu = put(d.path(), "TTF/DejaVuSans.ttf");
        let found = find_fonts(&[d.path().to_path_buf()]);
        assert_eq!(found, vec![("arabic", dejavu)]);
    }

    #[test]
    fn earlier_roots_win_and_missing_roots_are_fine() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = put(a.path(), "x/malgun.ttf");
        put(b.path(), "y/malgun.ttf");
        let found = find_fonts(&[
            PathBuf::from("/wsl-no-such-font-root"),
            a.path().to_path_buf(),
            b.path().to_path_buf(),
        ]);
        assert_eq!(found, vec![("korean", first)]);
    }

    #[test]
    fn folders_too_deep_are_not_searched() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "1/2/3/4/5/6/NotoSansThai-Regular.ttf");
        assert!(find_fonts(&[d.path().to_path_buf()]).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_folder_is_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        put(outside.path(), "NotoSansThai-Regular.ttf");
        std::os::unix::fs::symlink(outside.path(), d.path().join("loop")).unwrap();
        assert!(find_fonts(&[d.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn system_fonts_go_last_in_every_family() {
        let mut fonts = FontDefinitions::default();
        let before: Vec<(FontFamily, Vec<String>)> = fonts
            .families
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        add_as_last_fallback(
            &mut fonts,
            vec![("system-cjk".into(), FontData::from_static(b"x"))],
        );
        assert!(fonts.font_data.contains_key("system-cjk"));
        for (family, old) in before {
            let now = &fonts.families[&family];
            assert_eq!(now.last().map(String::as_str), Some("system-cjk"));
            assert_eq!(
                &now[..now.len() - 1],
                &old[..],
                "{family:?}: the order of the others is kept"
            );
        }
    }

    #[test]
    fn no_fonts_found_changes_nothing() {
        let mut fonts = FontDefinitions::default();
        let before = fonts.families.clone();
        let loaded = install_from(&mut fonts, &[PathBuf::from("/wsl-no-such-font-root")]);
        assert!(loaded.is_empty());
        assert_eq!(fonts.families, before);
    }

    /// With the real system fonts of this machine: every script of the audit must draw as real glyphs, in
    /// the launcher's own font families. Runs only where such fonts are installed; the test says so
    /// when a script has none (then that script keeps its boxes, as before the fix).
    #[test]
    fn this_machines_system_fonts_cover_the_audits_scripts() {
        let samples = [
            ("cjk", "\u{6e38}\u{620f}\u{30b2}\u{30fc}\u{30e0}"), // Chinese, Japanese
            ("korean", "\u{d55c}\u{ad6d}\u{c5b4}"),
            (
                "arabic",
                "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}",
            ),
            ("hebrew", "\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}"),
            ("thai", "\u{e44}\u{e17}\u{e22}"),
            ("devanagari", "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}"),
        ];
        let found = find_fonts(&system_roots());
        let t0 = std::time::Instant::now();
        let ctx = egui::Context::default();
        crate::ui::theme::install_fonts(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        eprintln!(
            "system fonts loaded: {:?} (install_fonts + first pass took {:?})",
            found,
            t0.elapsed()
        );
        // control: without the system fonts these scripts are boxes (this is what the audit saw)
        let plain = egui::Context::default();
        plain.set_fonts(FontDefinitions::default());
        plain
            .run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        for (group, text) in samples {
            let id = FontId::new(14.0, FontFamily::Proportional);
            assert!(
                !plain.fonts_mut(|f| f.has_glyphs(&id, text)),
                "{group}: the control already has glyphs, so this test proves nothing"
            );
        }
        let families = [
            FontFamily::Proportional,
            FontFamily::Name(crate::ui::theme::FONT_BOLD.into()),
            FontFamily::Name(crate::ui::theme::FONT_BLACK.into()),
            FontFamily::Name(crate::ui::theme::FONT_MONO.into()),
        ];
        for (group, text) in samples {
            let covered_by_a_found_font = found.iter().any(|(g, _)| *g == group)
                || (group == "korean" && found.iter().any(|(g, _)| *g == "cjk"))
                || (matches!(group, "arabic" | "hebrew")
                    && found.iter().any(|(_, p)| p.ends_with("DejaVuSans.ttf")));
            if !covered_by_a_found_font {
                eprintln!("NOT RUN for {group}: no system font for it on this machine");
                continue;
            }
            for family in &families {
                let id = FontId::new(14.0, family.clone());
                let ok = ctx.fonts_mut(|f| f.has_glyphs(&id, text));
                assert!(
                    ok,
                    "{group} text {text:?} still has no glyphs in {family:?}"
                );
            }
        }
    }
}
