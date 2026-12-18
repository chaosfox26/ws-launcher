//! The "App menu" entry (SPEC-B 8). Owner: worker "linux".
//!
//! Port of DesktopEntry.cs. On Wayland the taskbar finds a window's icon through a desktop entry named after
//! the window's app id (`wslauncher`), so the launcher keeps that entry up to date on every start: hidden
//! (`NoDisplay=true`) unless the player turned on cog -> App menu.
//!
//! The target folders are injectable ([`Targets`]); tests use a temp folder and never run the refresh tools.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wslauncher_core::text::normalize_look;

/// The window's app id, the entry's file name and the icon name prefix (GtkWindow.AppId).
pub const APP_ID: &str = "wslauncher";
const SIZES: [u32; 6] = [16, 32, 48, 64, 128, 256];
const LOOKS: [&str; 2] = ["nexus", "bezgelor"];
/// The name the retired C# launcher (and the first Rust build) used for its entry and icons. Those files
/// are leftovers: `remove_at` deletes them and `ensure_at` deletes the old entry.
const OLD_APP_ID: &str = "nexus-unleashed";

macro_rules! icon {
    ($look:literal, $size:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/",
            $look,
            "-",
            $size,
            ".png"
        ))
    };
}

/// The embedded icon PNG of a look and size, if there is one.
pub fn icon_bytes(look: &str, size: u32) -> Option<&'static [u8]> {
    let b: &'static [u8] = match (look, size) {
        ("nexus", 16) => icon!("nexus", 16),
        ("nexus", 32) => icon!("nexus", 32),
        ("nexus", 48) => icon!("nexus", 48),
        ("nexus", 64) => icon!("nexus", 64),
        ("nexus", 128) => icon!("nexus", 128),
        ("nexus", 256) => icon!("nexus", 256),
        ("bezgelor", 16) => icon!("bezgelor", 16),
        ("bezgelor", 32) => icon!("bezgelor", 32),
        ("bezgelor", 48) => icon!("bezgelor", 48),
        ("bezgelor", 64) => icon!("bezgelor", 64),
        ("bezgelor", 128) => icon!("bezgelor", 128),
        ("bezgelor", 256) => icon!("bezgelor", 256),
        _ => return None,
    };
    Some(b)
}

/// Where the entry and icons go. `share` is the XDG data folder (`~/.local/share`).
#[derive(Clone, Debug)]
pub struct Targets {
    pub share: PathBuf,
    /// Run `kbuildsycoca6/5` and `update-desktop-database` after a change. Tests turn this off.
    pub refresh: bool,
}

impl Targets {
    /// `$XDG_DATA_HOME` when it is an absolute path, else `$HOME/.local/share`.
    pub fn from_env() -> Self {
        let share = match std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            Some(p) => p,
            None => super::proton::home_dir().join(".local").join("share"),
        };
        Targets {
            share,
            refresh: true,
        }
    }

    #[cfg(test)]
    pub fn at(share: impl Into<PathBuf>, refresh: bool) -> Self {
        Targets {
            share: share.into(),
            refresh,
        }
    }

    pub fn entry_path(&self) -> PathBuf {
        self.share
            .join("applications")
            .join(format!("{APP_ID}.desktop"))
    }

    pub fn icon_path(&self, size: u32, look: &str) -> PathBuf {
        self.share
            .join("icons")
            .join("hicolor")
            .join(format!("{size}x{size}"))
            .join("apps")
            .join(format!("{APP_ID}-{look}.png"))
    }

    /// The old launcher's entry, `applications/nexus-unleashed.desktop`.
    fn old_entry_path(&self) -> PathBuf {
        self.share
            .join("applications")
            .join(format!("{OLD_APP_ID}.desktop"))
    }

    /// The old launcher's icons: `nexus-unleashed.png` and `nexus-unleashed-<look>.png` for every look,
    /// in every size this code manages.
    fn old_icon_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for s in SIZES {
            let dir = self
                .share
                .join("icons")
                .join("hicolor")
                .join(format!("{s}x{s}"))
                .join("apps");
            paths.push(dir.join(format!("{OLD_APP_ID}.png")));
            for l in LOOKS {
                paths.push(dir.join(format!("{OLD_APP_ID}-{l}.png")));
            }
        }
        paths
    }
}

/// Escape one Exec argument: the desktop-entry spec's two layers. Inside double quotes `"`, `` ` ``, `$` and
/// `\` need one backslash (the Exec layer); then the file's string layer doubles every backslash again, so
/// each of those four characters is written with TWO backslashes in front (`\\"`, ``\\` ``, `\\$`) and a
/// backslash itself as four. With one only, GLib sees an invalid escape and rejects the whole entry.
/// `%` is written `%%`. For an ordinary install path this is the C# text (`Exec="<path>"`).
fn exec_arg(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    for c in path.chars() {
        match c {
            '\\' => out.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A plain string value (`Path=`): only the file's string layer applies, so a backslash is doubled.
fn string_value(text: &str) -> String {
    text.replace('\\', "\\\\")
}

/// The exact entry text (DE:45-56). `look` is normalised. `Err` (plain English) when the launcher's path has a
/// line break or another control character: written into the file it would end the line and let the rest
/// pose as more keys (a second `Exec=`), so no entry is written for such a path.
pub fn entry_text(exe: &Path, look: &str, in_menu: bool) -> Result<String, String> {
    let exe_text = exe.to_string_lossy();
    if exe_text.chars().any(char::is_control) {
        return Err(format!(
            "The launcher's folder name has a line break or another control character ({exe_text:?}), so it \
             cannot be listed in the app menu. Rename the folder and start the launcher again."
        ));
    }
    let dir = exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=WS Launcher\nComment=Install and play WildStar\n\
         Exec={}\nPath={}\nIcon={APP_ID}-{}\nStartupWMClass={APP_ID}\nCategories=Game;\nTerminal=false\n{}",
        exec_arg(&exe_text),
        string_value(&dir),
        normalize_look(look),
        if in_menu { "" } else { "NoDisplay=true\n" }
    ))
}

/// Writes (or refreshes) the entry and the icons. `in_menu`: shown in the app menu (otherwise hidden, but
/// still there for the taskbar icon). Idempotent: with nothing changed it writes and runs nothing.
pub fn ensure_at(t: &Targets, exe: &Path, look: &str, in_menu: bool) -> Result<(), String> {
    // Refuse a path that cannot be written safely before anything on disk is touched.
    let text = entry_text(exe, look, in_menu)?;
    let mut icons_changed = false;
    for l in LOOKS {
        for s in SIZES {
            let Some(png) = icon_bytes(l, s) else {
                continue;
            };
            let path = t.icon_path(s, l);
            if fs::read(&path).is_ok_and(|have| have == png) {
                continue;
            }
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
            icons_changed = true;
        }
    }
    if icons_changed {
        // the hicolor theme notices new icons by its folder's time
        let hicolor = t.share.join("icons").join("hicolor");
        if let Ok(f) = fs::File::open(&hicolor) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
    }

    // The old launcher's entry would show a second menu item beside this one. Best effort: a file that
    // cannot be deleted must not stop the launcher from starting.
    let old_entry_removed = fs::remove_file(t.old_entry_path()).is_ok();

    let entry = t.entry_path();
    if !icons_changed
        && !old_entry_removed
        && fs::read_to_string(&entry).is_ok_and(|have| have == text)
    {
        return Ok(());
    }
    if let Some(dir) = entry.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(&entry, text).map_err(|e| format!("{}: {e}", entry.display()))?;
    if t.refresh {
        refresh_desktop(entry.parent().unwrap_or(&t.share));
    }
    Ok(())
}

/// Tells the desktop the entry changed, so an open window's taskbar icon follows at once (DE:63-93): KDE 6 only
/// needs `kbuildsycoca6`; else `kbuildsycoca5`, then `update-desktop-database`. Quiet, never blocks, never fails.
fn refresh_desktop(applications: &Path) {
    let steps: [(&str, Vec<&std::ffi::OsStr>); 3] = [
        ("kbuildsycoca6", vec![]),
        ("kbuildsycoca5", vec![]),
        ("update-desktop-database", vec![applications.as_os_str()]),
    ];
    for (program, args) in steps {
        let spawned = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                if program == "kbuildsycoca6" {
                    break; // KDE 6: the 5 one is not needed
                }
            }
            Err(_) => continue, // not installed here
        }
    }
}

/// Removes the entry, all look icons and the old launcher's files (`nexus-unleashed.desktop`,
/// `nexus-unleashed.png`, `nexus-unleashed-<look>.png`). Missing files are fine and no other program's file
/// is touched; the desktop cache is not refreshed and the hicolor folder time is not touched (DE:95-102).
pub fn remove_at(t: &Targets) -> Result<(), String> {
    let mut paths = vec![t.entry_path()];
    for l in LOOKS {
        for s in SIZES {
            paths.push(t.icon_path(s, l));
        }
    }
    paths.push(t.old_entry_path());
    paths.extend(t.old_icon_paths());
    for p in paths {
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Ok(())
}

/// What the controller calls at start, on a look change and on the App menu switch (the C# `Ensure(look, AppMenu)`):
/// writes the entry for `exe` and `look`, shown in the app menu when `enabled`, hidden (but still present, so the
/// taskbar finds its icon) when not. Idempotent. `Err(text)` on failure.
///
/// NOTE: `enabled == false` does NOT delete the entry: the C# hides it (`NoDisplay=true`) and only
/// `--remove-desktop-entry` ([`remove_at`]) deletes it.
pub fn sync(enabled: bool, exe: &Path, look: &str) -> Result<(), String> {
    ensure_at(&Targets::from_env(), exe, look, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe() -> PathBuf {
        PathBuf::from("/opt/Nexus Games/WSLauncher")
    }

    #[test]
    fn entry_text_is_exactly_the_c_sharp_text() {
        let want = "[Desktop Entry]\nType=Application\nName=WS Launcher\nComment=Install and play WildStar\n\
                    Exec=\"/opt/Nexus Games/WSLauncher\"\nPath=/opt/Nexus Games\nIcon=wslauncher-nexus\n\
                    StartupWMClass=wslauncher\nCategories=Game;\nTerminal=false\n";
        assert_eq!(entry_text(&exe(), "nexus", true).unwrap(), want);
        assert_eq!(
            entry_text(&exe(), "nexus", false).unwrap(),
            format!("{want}NoDisplay=true\n")
        );
        // the Icon uses the normalised look: anything that is not exactly "bezgelor" is nexus
        assert!(entry_text(&exe(), "bezgelor", true)
            .unwrap()
            .contains("Icon=wslauncher-bezgelor\n"));
        assert!(entry_text(&exe(), "Bezgelor", true)
            .unwrap()
            .contains("Icon=wslauncher-nexus\n"));
        assert!(entry_text(&exe(), "", true)
            .unwrap()
            .contains("Icon=wslauncher-nexus\n"));
    }

    #[test]
    fn exec_escaping_follows_the_desktop_entry_spec() {
        // Exec layer (one backslash) and string layer (every backslash doubled): two before " ` $, four for \
        assert_eq!(exec_arg("/a/b c"), "\"/a/b c\"");
        assert_eq!(exec_arg("/a\"b"), "\"/a\\\\\"b\"");
        assert_eq!(exec_arg("/a$b`c%d"), "\"/a\\\\$b\\\\`c%%d\"");
        assert_eq!(exec_arg("/a\\b"), "\"/a\\\\\\\\b\"");
    }

    /// Reads a written entry back the way GLib does: the string layer first (`\\` -> `\`; any other escape
    /// invalid), then the Exec quoting layer (inside quotes a backslash escapes only `"`, `` ` ``, `$`, `\`).
    fn glib_exec_value(line: &str) -> Result<String, String> {
        let mut unescaped = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                unescaped.push(c);
                continue;
            }
            match chars.next() {
                Some('\\') => unescaped.push('\\'),
                Some('s') => unescaped.push(' '),
                Some('n') => unescaped.push('\n'),
                Some('t') => unescaped.push('\t'),
                Some('r') => unescaped.push('\r'),
                other => return Err(format!("invalid escape \\{other:?}")),
            }
        }
        let inner = unescaped
            .strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .ok_or("not quoted")?;
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some(n @ ('"' | '`' | '$' | '\\')) => out.push(n),
                    other => return Err(format!("invalid quoted escape {other:?}")),
                },
                '%' if chars.clone().next() == Some('%') => {
                    chars.next();
                    out.push('%');
                }
                '"' | '`' | '$' => return Err(format!("unescaped {c}")),
                c => out.push(c),
            }
        }
        Ok(out)
    }

    #[test]
    fn the_exec_line_reads_back_to_the_original_path_through_both_layers() {
        for path in [
            "/opt/Nexus Games/WSLauncher",
            "/homes/me/$HOME/WS\"Launcher\"/x",
            "/homes/me/`id`/x",
            "/homes/me/back\\slash/100%/x",
        ] {
            let text = entry_text(Path::new(path), "nexus", true).unwrap();
            let exec = text
                .lines()
                .find_map(|l| l.strip_prefix("Exec="))
                .unwrap_or_else(|| panic!("no Exec line in {text}"));
            assert_eq!(glib_exec_value(exec).as_deref(), Ok(path), "{exec}");
        }
    }

    #[test]
    fn path_is_string_escaped_too() {
        let text = entry_text(Path::new("/a/b\\c d/WSLauncher"), "nexus", true).unwrap();
        assert!(text.contains("\nPath=/a/b\\\\c d\n"), "{text}");
    }

    #[test]
    fn a_path_with_a_control_character_is_refused_and_nothing_is_written() {
        // a line break would end the Path line and start a second Exec= (security-2)
        let evil = Path::new("/homes/me/x\nExec=/bin/evil\n/WSLauncher");
        let err = entry_text(evil, "nexus", true).unwrap_err();
        assert!(err.contains("control character"), "{err}");
        assert!(!err.contains('\n'), "the message itself stays on one line");
        for bad in ["/a\rb/x", "/a\tb/x", "/a\u{7f}b/x", "/a\u{0}b/x"] {
            assert!(
                entry_text(Path::new(bad), "nexus", true).is_err(),
                "{bad:?}"
            );
        }
        let tmp = tempfile::tempdir().unwrap();
        let t = Targets::at(tmp.path().join("share"), false);
        let err = ensure_at(&t, evil, "nexus", true).unwrap_err();
        assert!(err.contains("control character"), "{err}");
        assert!(
            !t.share.exists(),
            "no entry and no icon is written for such a path"
        );
    }

    #[test]
    fn all_twelve_icons_are_embedded_and_png() {
        for l in LOOKS {
            for s in SIZES {
                let b = icon_bytes(l, s).unwrap_or_else(|| panic!("{l}-{s} missing"));
                assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
            }
        }
        assert!(icon_bytes("nexus", 17).is_none());
        assert!(icon_bytes("other", 16).is_none());
    }

    #[test]
    fn install_writes_entry_and_all_icons_into_a_temp_xdg_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Targets::at(tmp.path().join("share"), false);
        ensure_at(&t, &exe(), "bezgelor", false).unwrap();
        let entry = fs::read_to_string(t.entry_path()).unwrap();
        assert!(
            entry.contains("Icon=wslauncher-bezgelor\n") && entry.ends_with("NoDisplay=true\n")
        );
        for l in LOOKS {
            for s in SIZES {
                assert_eq!(
                    fs::read(t.icon_path(s, l)).unwrap(),
                    icon_bytes(l, s).unwrap()
                );
            }
        }
        assert!(t
            .share
            .join("icons/hicolor/48x48/apps/wslauncher-nexus.png")
            .is_file());

        // second call: nothing is rewritten
        let m1 = fs::metadata(t.entry_path()).unwrap().modified().unwrap();
        let i1 = fs::metadata(t.icon_path(16, "nexus"))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        ensure_at(&t, &exe(), "bezgelor", false).unwrap();
        assert_eq!(
            fs::metadata(t.entry_path()).unwrap().modified().unwrap(),
            m1
        );
        assert_eq!(
            fs::metadata(t.icon_path(16, "nexus"))
                .unwrap()
                .modified()
                .unwrap(),
            i1
        );

        // turning the menu on rewrites the entry (no NoDisplay)
        ensure_at(&t, &exe(), "bezgelor", true).unwrap();
        assert!(!fs::read_to_string(t.entry_path())
            .unwrap()
            .contains("NoDisplay"));
        // a look change rewrites the Icon line
        ensure_at(&t, &exe(), "nexus", true).unwrap();
        assert!(fs::read_to_string(t.entry_path())
            .unwrap()
            .contains("Icon=wslauncher-nexus\n"));
    }

    #[test]
    fn a_damaged_icon_is_repaired_and_a_moved_launcher_updates_the_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Targets::at(tmp.path(), false);
        ensure_at(&t, &exe(), "nexus", true).unwrap();
        fs::write(t.icon_path(32, "nexus"), b"junk").unwrap();
        ensure_at(&t, &PathBuf::from("/new/place/WSLauncher"), "nexus", true).unwrap();
        assert_eq!(
            fs::read(t.icon_path(32, "nexus")).unwrap(),
            icon_bytes("nexus", 32).unwrap()
        );
        assert!(fs::read_to_string(t.entry_path())
            .unwrap()
            .contains("Exec=\"/new/place/WSLauncher\"\nPath=/new/place\n"));
    }

    /// The files the retired launcher (and the first Rust build) left: `nexus-unleashed.desktop`,
    /// `nexus-unleashed.png` and `nexus-unleashed-<look>.png` in every size this code manages.
    fn old_files(share: &Path) -> Vec<PathBuf> {
        let mut v = vec![share.join("applications/nexus-unleashed.desktop")];
        for s in SIZES {
            let dir = share.join(format!("icons/hicolor/{s}x{s}/apps"));
            v.push(dir.join("nexus-unleashed.png"));
            for l in LOOKS {
                v.push(dir.join(format!("nexus-unleashed-{l}.png")));
            }
        }
        v
    }

    fn write_all(files: &[PathBuf]) {
        for f in files {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, b"old").unwrap();
        }
    }

    #[test]
    fn remove_deletes_entry_icons_and_legacy_icons_and_tolerates_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Targets::at(tmp.path(), false);
        remove_at(&t).unwrap(); // nothing there: fine
        ensure_at(&t, &exe(), "nexus", true).unwrap();
        let old = old_files(tmp.path());
        write_all(&old);
        let other = tmp.path().join("icons/hicolor/48x48/apps/someone-else.png");
        fs::write(&other, b"keep").unwrap();
        let other_entry = tmp.path().join("applications/someone-else.desktop");
        fs::write(&other_entry, b"keep").unwrap();
        remove_at(&t).unwrap();
        assert!(!t.entry_path().exists());
        for f in &old {
            assert!(!f.exists(), "{} should be gone", f.display());
        }
        for l in LOOKS {
            for s in SIZES {
                assert!(!t.icon_path(s, l).exists());
            }
        }
        assert!(
            other.exists() && other_entry.exists(),
            "other programs' files are not ours to delete"
        );
        remove_at(&t).unwrap(); // second time: everything is already gone, still fine
    }

    #[test]
    fn ensure_removes_the_old_desktop_entry_so_the_menu_has_no_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Targets::at(tmp.path(), false);
        ensure_at(&t, &exe(), "nexus", true).unwrap();
        let old = tmp.path().join("applications/nexus-unleashed.desktop");
        let old_icon = tmp
            .path()
            .join("icons/hicolor/48x48/apps/nexus-unleashed.png");
        fs::write(&old, b"[Desktop Entry]\nName=old\n").unwrap();
        fs::write(&old_icon, b"old").unwrap();
        // Nothing else changed: the clean-up must still happen.
        ensure_at(&t, &exe(), "nexus", true).unwrap();
        assert!(!old.exists(), "the old entry is removed on start-up");
        assert!(t.entry_path().is_file(), "the new entry stays");
        assert!(
            old_icon.exists(),
            "old icons are only removed by --remove-desktop-entry"
        );
        ensure_at(&t, &exe(), "nexus", true).unwrap(); // and a missing old entry is fine
    }

    #[test]
    fn real_targets_follow_xdg_data_home_only_when_absolute() {
        // from_env reads the process environment; only check the pure parts here (no env mutation in tests)
        let t = Targets::at("/x/share", false);
        assert_eq!(
            t.entry_path(),
            PathBuf::from("/x/share/applications/wslauncher.desktop")
        );
        assert_eq!(
            t.icon_path(64, "nexus"),
            PathBuf::from("/x/share/icons/hicolor/64x64/apps/wslauncher-nexus.png")
        );
    }
}
