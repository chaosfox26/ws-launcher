//! Stand-in CDN for end-to-end tests of the web mirror. Serves a folder over HTTP/1.1 on 127.0.0.1.
//!
//! ```text
//! cargo run -p wslauncher-core --example standin -- <folder> <port> [--drop-once-after N] [--ignore-range]
//!                                              [--make-manifest] [--max-seconds S]
//! ```
//!
//! * `<port>` 0 picks a free port; the chosen address is printed as `listening on http://127.0.0.1:<port>/`.
//! * `<port>` is always required (without it the program prints its usage and exits with code 2).
//!   Pass `-` as the port to only write the manifest and exit.
//! * `--make-manifest` first writes `<folder>/manifest.json` (SHA-256 of every file except
//!   `manifest.json`, `*.part` and `*.sha256`; version `16042`).
//! * `--drop-once-after N` closes the connection once, after N body bytes of the first response bigger than N.
//! * `--ignore-range` answers Range requests with the whole file (200).
//! * `--max-seconds S` exits by itself after S seconds (default 3600).
//!
//! The server handles `GET` only, one request per connection. It only serves files inside `<folder>`: a path
//! with `..`, `:` or a backslash in it, or a symlink that leads out of the folder, answers 404. Stop it with
//! its PID.

#[path = "../tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::time::Duration;

fn usage() -> ! {
    eprintln!(
        "usage: standin <folder> <port|-> [--drop-once-after N] [--ignore-range] [--make-manifest] [--max-seconds S]"
    );
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().unwrap_or_else(|| usage()));
    let port_arg = args.next().unwrap_or_else(|| usage());
    let mut drop_after: Option<usize> = None;
    let mut ignore_range = false;
    let mut make_manifest = false;
    let mut max_seconds = 3600u64;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--drop-once-after" => {
                drop_after = Some(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or_else(|| usage()),
                )
            }
            "--ignore-range" => ignore_range = true,
            "--make-manifest" => make_manifest = true,
            "--max-seconds" => {
                max_seconds = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            _ => usage(),
        }
    }
    if !folder.is_dir() {
        eprintln!("not a folder: {}", folder.display());
        std::process::exit(2);
    }
    if make_manifest {
        match support::write_manifest_for_dir(&folder) {
            Ok(n) => println!("wrote manifest.json with {n} files"),
            Err(e) => {
                eprintln!("could not write manifest.json: {e}");
                std::process::exit(1);
            }
        }
    }
    if port_arg == "-" {
        return;
    }
    let port: u16 = port_arg.parse().unwrap_or_else(|_| usage());
    let server = match support::StandIn::start_dir(&folder, port) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot listen on port {port}: {e}");
            std::process::exit(1);
        }
    };
    server.set(|b| {
        b.drop_once_after = drop_after;
        b.ignore_range = ignore_range;
    });
    println!("listening on {}", server.url());
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::thread::sleep(Duration::from_secs(max_seconds));
    println!("max time reached, exiting");
}
