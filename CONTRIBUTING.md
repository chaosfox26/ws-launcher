# Contributing

Thanks for helping. Bug reports, fixes and tests on real Windows are all welcome.

## Reporting a bug

Open an issue: https://github.com/chaosfox26/ws-launcher/issues. Say what you did, what you expected, what
happened, your system (Windows version, or Linux distribution and Proton version), and the launcher version
(`WSLauncher --version`). Check [KNOWN-ISSUES.md](launcher-rs/KNOWN-ISSUES.md) first.

Logs and `config.json` contain folder paths, and so your user name. Look before you paste them.

## Changing the code

The launcher is in `launcher-rs/` (Rust); the reference installer is in `community/` (Python).

```
cd launcher-rs
cargo fmt --all --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 docs/sync_docs.py --check     # the code map and API map must match the source
./build.sh                            # builds the three programs into dist/ (on a Mac: the macOS program)
```

- [CODE_MAP.md](launcher-rs/CODE_MAP.md) and [API_MAP.md](launcher-rs/API_MAP.md) say where everything is. When a
  change moves line numbers, `sync_docs.py --check` names the rows to update.
- Add or update a test with every behaviour change.
- Tests and examples use made-up data only: no real names, e-mail addresses, home-folder paths or keys.

## Licence

By contributing you agree that your contribution is licensed under AGPL-3.0-only, like the rest of the launcher
(GPL-3.0-or-later for `community/`).
