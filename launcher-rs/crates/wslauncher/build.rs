//! Build script of the launcher.
//!
//! Linux and macOS builds: embed the Windows build of this same program (the "game starter" that Proton or Wine runs with
//! `--launch`). `build.sh` builds the Windows binary first and passes its path in `WSLAUNCHER_HELPER_EXE`; this
//! script copies it to `OUT_DIR/helper.exe`, which `platform/linux/runtime.rs` includes with
//! `include_bytes!`. Without `WSLAUNCHER_HELPER_EXE` (a dev build) an empty file is written and the program says
//! at Play time that this build has no embedded Windows helper (`WSLAUNCHER_HELPER_PATH` overrides it for dev).
//!
//! Every other target (the Windows build itself) gets an empty `helper.exe`: nothing is embedded there.
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WSLAUNCHER_HELPER_EXE");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("helper.exe");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let source = env::var_os("WSLAUNCHER_HELPER_EXE").filter(|v| !v.is_empty());

    if target_os != "linux" && target_os != "macos" {
        fs::write(&out, b"").expect("write empty helper.exe");
        if target_os == "windows" {
            embed_windows_icon();
        }
        return;
    }

    match source {
        None => {
            fs::write(&out, b"").expect("write empty helper.exe");
            println!(
                "cargo:warning=WSLAUNCHER_HELPER_EXE is not set: this build has no embedded Windows helper, \
                 so Play will not work (set WSLAUNCHER_HELPER_PATH at run time for development, or build with build.sh)"
            );
        }
        Some(path) => {
            let path = PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = fs::read(&path).unwrap_or_else(|e| {
                panic!(
                    "WSLAUNCHER_HELPER_EXE ({}) cannot be read: {e}",
                    path.display()
                )
            });
            if bytes.len() < 1024 || &bytes[..2] != b"MZ" {
                panic!(
                    "WSLAUNCHER_HELPER_EXE ({}) is not a Windows executable (no MZ header, or too small)",
                    path.display()
                );
            }
            fs::write(&out, &bytes).expect("copy helper.exe into OUT_DIR");
        }
    }
}

/// The application manifest of WSLauncher.exe, like the setup's (`wslauncher-setup/setup.manifest`): runs as
/// the user who starts it (no elevation prompt) and says it was made for Windows 10 and 11, which is also
/// where "Windows 10 or later" comes from. No UTF-8 code page and no DPI setting: the program only uses the
/// wide Windows calls, and the window library sets its own DPI mode.
const APP_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="WSLauncher.App" version="1.0.0.0" processorArchitecture="amd64"/>
  <description>WS Launcher</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
</assembly>
"#;

/// Windows build: give the .exe its icon (assets/app.ico) and its application manifest by compiling a small
/// resource script with the MinGW `windres` (`x86_64-w64-mingw32-windres`, or plain `windres` when building on
/// Windows) and linking the object into the binary. A missing windres is not fatal: the exe just has no icon
/// and no manifest (warning printed).
fn embed_windows_icon() {
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let ico = manifest.join("../../assets/app.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let rc = out_dir.join("app.rc");
    let obj = out_dir.join("app_res.o");
    let ico_text = ico
        .canonicalize()
        .unwrap_or(ico.clone())
        .to_string_lossy()
        .replace('\\', "/");
    let man = out_dir.join("app.manifest");
    fs::write(&man, APP_MANIFEST).expect("write app.manifest");
    let man_text = man.to_string_lossy().replace('\\', "/");
    // Resource type 24 (RT_MANIFEST), id 1: the place Windows looks for an exe's own manifest.
    fs::write(&rc, format!("1 ICON \"{ico_text}\"\n1 24 \"{man_text}\"\n")).expect("write app.rc");
    for tool in ["x86_64-w64-mingw32-windres", "windres"] {
        match std::process::Command::new(tool)
            .arg("-O")
            .arg("coff")
            .arg(&rc)
            .arg(&obj)
            .status()
        {
            Ok(status) if status.success() => {
                println!("cargo:rustc-link-arg-bins={}", obj.display());
                return;
            }
            // Only "no such program" means the tool is missing. A tool that ran and failed (a bad .rc, a
            // missing icon) must not be reported as missing: the exe would be linked without its icon and
            // manifest and nobody would notice.
            Ok(status) => panic!("{tool} failed ({status}) on {}", rc.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("could not run {tool}: {e}"),
        }
    }
    println!(
        "cargo:warning=windres not found: the Windows exe is built without its icon and manifest"
    );
}
