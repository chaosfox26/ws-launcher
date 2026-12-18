//! Windows build of the installer: embeds the launcher (`WSLAUNCHER_SETUP_PAYLOAD`, default `../../dist/WSLauncher.exe`,
//! which `build.sh` builds first) as `OUT_DIR/payload.exe`, and links the icon plus an application manifest
//! (`asInvoker`: never asks for admin rights; common controls v6; DPI aware). It also embeds the workspace's
//! `LICENSE` and `THIRD-PARTY-NOTICES.txt` (`license.txt`, `notices.txt`), which the setup installs beside the
//! launcher. Other targets get empty files for all of them.
//!
//! The Windows build fails when the launcher to embed is older than the launcher's sources (set
//! `WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD=1` to build with it anyway) or when `windres` runs and fails.
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// The launcher's inputs, relative to the workspace root: what the embedded exe is built from.
const LAUNCHER_SOURCES: [&str; 6] = [
    "crates/wslauncher/src",
    "crates/wslauncher/build.rs",
    "crates/wslauncher/Cargo.toml",
    "crates/wslauncher-core/src",
    "crates/wslauncher-core/Cargo.toml",
    "assets",
];

/// Newest modification time of a file under `path` (a file or a folder tree), if any.
fn newest_mtime(path: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(path).ok()?;
    let own = meta.modified().ok();
    if !meta.is_dir() {
        return own;
    }
    let mut newest = None;
    for entry in fs::read_dir(path).ok()?.flatten() {
        if let Some(t) = newest_mtime(&entry.path()) {
            newest = newest.max(Some(t));
        }
    }
    newest
}

/// `YYYY-MM-DD HH:MM:SS UTC` without a date library (days-to-civil, proleptic Gregorian).
fn utc(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// Says which launcher is being embedded, and stops the build when it is older than its sources: a setup
/// built by hand (outside build.sh) would otherwise ship whatever stale exe `dist/` happens to hold.
fn check_payload(payload: &Path, root: &Path) {
    let Ok(built) = fs::metadata(payload).and_then(|m| m.modified()) else {
        return;
    };
    let name = payload
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let size = fs::metadata(payload).map_or(0, |m| m.len());
    println!(
        "cargo:warning=embedding the launcher {name} ({size} bytes, built {})",
        utc(built)
    );
    let mut newest: Option<(SystemTime, &str)> = None;
    for rel in LAUNCHER_SOURCES {
        let path = root.join(rel);
        println!("cargo:rerun-if-changed={}", path.display());
        if let Some(t) = newest_mtime(&path) {
            if newest.is_none_or(|(n, _)| t > n) {
                newest = Some((t, rel));
            }
        }
    }
    if let Some((t, rel)) = newest {
        if t > built && env::var("WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD").as_deref() != Ok("1") {
            panic!(
                "the launcher to embed ({name}, built {}) is older than its source {rel} (changed {}). \
                 Build the launcher first (build.sh does), or set WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD=1.",
                utc(built),
                utc(t)
            );
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WSLAUNCHER_SETUP_PAYLOAD");
    println!("cargo:rerun-if-env-changed=WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD");
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let out = out_dir.join("payload.exe");
    let root = manifest_dir.join("../..");
    let texts = [
        ("LICENSE", "license.txt"),
        ("THIRD-PARTY-NOTICES.txt", "notices.txt"),
    ];
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        fs::write(&out, b"").expect("write empty payload");
        for (_, embedded) in texts {
            fs::write(out_dir.join(embedded), b"").expect("write empty licence text");
        }
        return;
    }
    // Missing licence texts stop the build: a setup must never install without them.
    for (file, embedded) in texts {
        let source = root.join(file);
        println!("cargo:rerun-if-changed={}", source.display());
        let bytes = fs::read(&source)
            .unwrap_or_else(|e| panic!("cannot read {} to embed it: {e}", source.display()));
        fs::write(out_dir.join(embedded), bytes).expect("copy licence text");
    }
    let payload = env::var_os("WSLAUNCHER_SETUP_PAYLOAD")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../../dist/WSLauncher.exe"));
    println!("cargo:rerun-if-changed={}", payload.display());
    match fs::read(&payload) {
        Ok(bytes) if bytes.len() > 1024 && &bytes[..2] == b"MZ" => {
            check_payload(&payload, &root);
            fs::write(&out, &bytes).expect("copy payload")
        }
        _ => {
            fs::write(&out, b"").expect("write empty payload");
            println!(
                "cargo:warning=no launcher to embed ({}): this setup build refuses to install; build with build.sh",
                payload.display()
            );
        }
    }
    embed_resources(&manifest_dir, &out_dir);
}

fn embed_resources(manifest_dir: &std::path::Path, out_dir: &std::path::Path) {
    let fwd = |p: PathBuf| {
        p.canonicalize()
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let ico = manifest_dir.join("../../assets/app.ico");
    let man = manifest_dir.join("setup.manifest");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed={}", man.display());
    let rc = out_dir.join("setup.rc");
    let obj = out_dir.join("setup_res.o");
    fs::write(
        &rc,
        format!("1 ICON \"{}\"\n1 24 \"{}\"\n", fwd(ico), fwd(man)),
    )
    .expect("write setup.rc");
    for tool in ["x86_64-w64-mingw32-windres", "windres"] {
        match std::process::Command::new(tool)
            .args(["-O", "coff"])
            .arg(&rc)
            .arg(&obj)
            .status()
        {
            Ok(status) if status.success() => {
                println!("cargo:rustc-link-arg-bins={}", obj.display());
                return;
            }
            // Only "no such program" means the tool is missing. A tool that ran and failed (a bad .rc, a
            // missing icon) must not be reported as missing: the setup would be linked without its
            // manifest and nobody would notice.
            Ok(status) => panic!("{tool} failed ({status}) on {}", rc.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("could not run {tool}: {e}"),
        }
    }
    println!(
        "cargo:warning=windres not found: the setup exe is built without its icon and manifest"
    );
}
