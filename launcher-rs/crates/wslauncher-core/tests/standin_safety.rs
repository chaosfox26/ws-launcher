//! The test stand-in server (tests/support) must never serve a file from outside the folder it was given,
//! and the manifests it writes must be valid JSON whatever the file names are (audit item config-12).
//! Uses 127.0.0.1 and temp folders only.

mod support;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use support::*;

/// One raw `GET <target>`; returns the status code and the body.
fn raw_get(srv: &StandIn, target: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(srv.addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    write!(
        s,
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let split = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .unwrap_or(all.len());
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    let code = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (code, all[split..].to_vec())
}

fn write(dir: &Path, rel: &str, data: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

#[test]
fn files_inside_the_folder_are_served() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.bin", b"alpha");
    write(dir.path(), "sub/b.bin", b"beta");
    let srv = StandIn::start_dir(dir.path(), 0).unwrap();
    assert_eq!(raw_get(&srv, "/a.bin"), (200, b"alpha".to_vec()));
    assert_eq!(raw_get(&srv, "/sub/b.bin"), (200, b"beta".to_vec()));
    assert_eq!(raw_get(&srv, "/missing.bin").0, 404);
}

#[test]
fn a_colon_in_a_path_component_is_refused_even_when_such_a_file_exists() {
    // `PathBuf::push("C:")` on Windows replaces the whole folder with the drive; the stand-in refuses every
    // component with a colon so that cannot happen. Here the file really exists, and is still refused.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "C:/inside.txt", b"drive");
    write(dir.path(), "name:stream", b"stream");
    let srv = StandIn::start_dir(dir.path(), 0).unwrap();
    assert_eq!(raw_get(&srv, "/C:/inside.txt").0, 404);
    assert_eq!(raw_get(&srv, "/name:stream").0, 404);
    assert_eq!(raw_get(&srv, "/C:/Windows/win.ini").0, 404);
    assert_eq!(raw_get(&srv, "/c:\\x").0, 404);
}

#[test]
fn dot_dot_and_backslash_paths_are_refused() {
    let outer = tempfile::tempdir().unwrap();
    write(outer.path(), "secret.txt", b"secret");
    write(outer.path(), "served/ok.txt", b"ok");
    write(outer.path(), "served/sub/b.txt", b"b");
    let srv = StandIn::start_dir(&outer.path().join("served"), 0).unwrap();
    assert_eq!(raw_get(&srv, "/ok.txt").0, 200);
    assert_eq!(raw_get(&srv, "/sub/b.txt").0, 200);
    assert_eq!(raw_get(&srv, "/../secret.txt").0, 404);
    assert_eq!(raw_get(&srv, "/sub/../../secret.txt").0, 404);
    assert_eq!(raw_get(&srv, "/..\\secret.txt").0, 404);
    assert_eq!(raw_get(&srv, "/sub//b.txt").0, 404, "an empty component");
    assert_eq!(raw_get(&srv, "/sub/./b.txt").0, 404, "a dot component");
}

#[cfg(unix)]
#[test]
fn a_symlink_that_leads_out_of_the_folder_is_not_followed() {
    use std::os::unix::fs::symlink;
    let outer = tempfile::tempdir().unwrap();
    write(outer.path(), "secret.txt", b"secret");
    write(outer.path(), "outside/deep.txt", b"deep");
    write(outer.path(), "served/ok.txt", b"ok");
    let served = outer.path().join("served");
    symlink(outer.path().join("secret.txt"), served.join("link-file")).unwrap();
    symlink(outer.path().join("outside"), served.join("link-dir")).unwrap();
    symlink(served.join("ok.txt"), served.join("link-inside")).unwrap();
    let srv = StandIn::start_dir(&served, 0).unwrap();
    assert_eq!(raw_get(&srv, "/link-file").0, 404);
    assert_eq!(raw_get(&srv, "/link-dir/deep.txt").0, 404);
    assert_eq!(
        raw_get(&srv, "/link-inside"),
        (200, b"ok".to_vec()),
        "a link that stays inside the folder is fine"
    );
}

#[test]
fn manifest_json_escapes_quotes_and_backslashes() {
    let files = vec![
        ("plain.bin".to_string(), b"one".to_vec()),
        ("we\"ird\\name.bin".to_string(), b"two".to_vec()),
        ("line\nbreak.bin".to_string(), b"three".to_vec()),
    ];
    let text = manifest_json("7", &files);
    let v: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(v["version"], "7");
    let listed: Vec<(String, u64, String)> = v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap().to_string(),
                e["size"].as_u64().unwrap(),
                e["sha256"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let want: Vec<(String, u64, String)> = files
        .iter()
        .map(|(p, d)| (p.clone(), d.len() as u64, sha256_hex(d)))
        .collect();
    assert_eq!(listed, want);
    assert!(text.ends_with('\n'));
}

#[cfg(unix)]
#[test]
fn a_manifest_written_for_a_folder_is_valid_json_and_skips_links_and_leftovers() {
    use std::os::unix::fs::symlink;
    let outer = tempfile::tempdir().unwrap();
    write(outer.path(), "secret.txt", b"secret");
    let dir = outer.path().join("served");
    write(&dir, "plain.bin", b"abc");
    write(&dir, "q\"uote.bin", b"quoted");
    write(&dir, "x.part", b"leftover");
    write(&dir, "x.sha256", b"leftover");
    symlink(outer.path().join("secret.txt"), dir.join("link")).unwrap();
    let n = write_manifest_for_dir(&dir).unwrap();
    assert_eq!(n, 2);
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    let mut paths: Vec<&str> = v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    paths.sort();
    assert_eq!(paths, ["plain.bin", "q\"uote.bin"]);
}
