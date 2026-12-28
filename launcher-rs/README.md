# WS Launcher (Rust)

One code base, two single-file programs: `dist/WSLauncher` (Linux, plays through Proton) and
`dist/WSLauncher.exe` (Windows 10 or later, starts WildStar64.exe directly, no Proton code at all). Native window (egui), no web view,
no .NET. It also builds and plays on macOS (through Wine), see [macOS](#macos). Its `data/config.json` has the same format the old C# launcher used. Goal and acceptance checks: [notes/PLAN.md](notes/PLAN.md). Behaviour spec: [notes/SPEC.md](notes/SPEC.md).
Failures and open items: [notes/FAILURES.md](notes/FAILURES.md).

## Layout

- `crates/wslauncher-core`: no UI. Config, text rules, Portable data folder, client locator, `.index`/`KCAP` reader, NXLY layout assembler,
  local and web mirror sources, installer, manifest checks, live CDN probe. Unit tests plus a stand-in HTTP server (`tests/support`,
  `examples/standin.rs`).
- `crates/wslauncher`: the program. `controller/` (the brain: settings, install job, probe, Play), `ui/` (egui window),
  `platform/linux/` (Proton manager, Proton Play, desktop entry, embedded Windows helper), `platform/windows/` (CreateProcessW Play, the
  `--launch` helper), `platform/macos/` (Wine download, Wine Play), `cli/` (headless install, self-check). The platform is chosen at build time.
- `assets/` (banner, logos, icons, Noto fonts with their OFL licence), `tests/` (fingerprint of the verified install, helper scripts).
- `LICENSE`, `THIRD-PARTY-NOTICES.txt` and `licenses/`: the project licence, the generated notices for every third-party part inside the programs, and the licence texts the generator reads (`licenses/handwritten` holds texts for crates that ship none). `tools/gen_notices.py` rebuilds the notices.

## Build

```
./build.sh          # Windows first, then Linux (which embeds the Windows exe as its Proton game starter) -> dist/; on a Mac: the macOS program, see macOS below
```
Needs these tools on the build machine: the Rust toolchain (rustup, stable, targets `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-gnu`; tested with rustc 1.100.1, and the project keeps no `rust-toolchain.toml` on purpose), MinGW-w64 GCC
(`x86_64-w64-mingw32-gcc`, `windres`), `cargo-zigbuild` and `zig` for the Linux target (it links against glibc 2.28; Arch/CachyOS: `sudo pacman -S cargo-zigbuild`), the binutils tools `objdump`, `readelf` and `strings`, and `flock`.

Folders outside the project that the build reads (it does not write them, except the caches): the cargo registry cache (`$CARGO_HOME`, `~/.cargo` by default; the first build needs network access to crates.io, `build.sh` uses `--locked`), the rustup toolchain (`$RUSTUP_HOME`, `~/.rustup`), and zig's caches in `~/.cache` (rebuilt when missing). The programs themselves need no folder outside the project to build, only these tools.

`build.sh` builds and checks everything in `target/dist-stage` first and moves five files into `dist/` only at the very end (`WSLauncher.exe`, `WSLauncher`, `WS Setup.exe`, `THIRD-PARTY-NOTICES.txt`, `LICENSE`), so a failed build leaves `dist/` as it was and `dist/data` is never touched. It always builds into the project's own `target/` (whatever `CARGO_TARGET_DIR` says), hides the project, target, cargo and rustup folders from the programs, checks that the notices match the SHA-256 of `Cargo.lock`, checks the resources of both `.exe` files (the setup's icon and manifest), and ends with a privacy check: no home folder, user name or project folder may remain in a program. `./build.sh --check-privacy FILE...` runs only that check. The build is repeatable with the same toolchain, settings and folders (two runs gave identical files); it is not claimed to be identical across machines or with a different `CARGO_HOME`.
Runtime (Linux): glibc 2.28 or newer (Debian 10, Ubuntu 20.04, Fedora 29, RHEL 8 or later), and no other library at link time; the window loads Wayland or X11, libxkbcommon and an OpenGL/EGL driver at run time, and the
folder picker uses xdg-desktop-portal, else kdialog, else zenity. HTTPS trusts the system's certificate store (the `ca-certificates` package or your distribution's equivalent). A Linux system that holds no readable CA certificate makes the launcher use the certificate roots built into the program instead and say so with one `NOTE:` line on stderr; the server's certificate is still checked in full. Runtime (Windows): Windows 10 or later (the program carries a manifest that lists Windows 10 and 11; Windows 8.1 fails with a loader error), only system DLLs (works under Wine); it uses the Windows certificate store and the Windows system proxy (not run on real Windows here).

## macOS

There is no macOS download yet, so build it on a Mac with Apple Silicon. You need [Homebrew](https://brew.sh) and about 5 GB of free space for the tools and the build.

1. Install the tools (once):

   ```
   xcode-select --install                                               # Apple's command line tools
   brew install mingw-w64                                               # builds the Windows game starter that the program embeds
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh       # Rust; open a new terminal afterwards
   rustup target add aarch64-apple-darwin x86_64-pc-windows-gnu
   softwareupdate --install-rosetta                                     # needed to play, not to build
   ```

2. Build, from the top of the repository:

   ```
   cd launcher-rs
   ./build.sh
   ```

3. Start it: `dist/WSLauncher`. Settings, logs and Wine go into `dist/data`; a later build leaves that folder alone.

Without MinGW, embed a finished Windows exe of the same version instead: `WSLAUNCHER_HELPER_EXE=/path/to/WSLauncher.exe ./build.sh`.

- When the newest macOS SDK is too new for the Rust toolchain, the script uses an older installed one; `SDKROOT` overrides that.
- It checks that the program is for macOS 11 or later, needs only libraries that are part of macOS, is signed (ad hoc), passes `--self-check` and holds no folder names of your machine. Only a Mac can build it, and a Mac does not build the Linux program or the Windows installer.
- For an Intel Mac use cargo: `WSLAUNCHER_HELPER_EXE=/full/path/to/WSLauncher.exe cargo build --release --locked -p wslauncher --target x86_64-apple-darwin`.
- **First Play:** downloads Wine Staging 11.23 and DXVK 1.10.3 (about 230 MB) from their GitHub releases, checks their SHA-256 and sets them up in `data/wine`. Keep 2 GB free; about 1.3 GB stays in use.
- **Logs:** `data/logs/wine.txt`.
- **Tested:** on one Apple Silicon Mac: a full install from the CDN, first Play from an empty data folder, login and character creation, and closing the game with the launcher. The Intel build passed `--self-check` under Rosetta; it has not run on a real Intel Mac.
- **Not done:** a signed `.app`. macOS may refuse to open a copy that was downloaded in a browser.

## Run

```
dist/WSLauncher                                   # the window
dist/WSLauncher --version | --self-check          # non-GUI checks (the .exe works the same under Wine)
dist/WSLauncher --install <dir> --source cdn|mirror:<folder>|url:<https url> --yes [--host H] [--lang en|de|fr] [--keep-pack] [--cache-dir DIR]
dist/WSLauncher --clear-download-cache [--yes] [--cache-dir DIR]   # list, or with --yes remove, the downloads web installs leave behind
WSLauncher.exe --launch <exe> <args...>           # Windows game starter (used by the Linux build through Proton)
```
`--install` prints progress, exits 0 only on a verified install (client found, five archives present, every loose file matches its
index entry in size and mtime). Exit codes: 0 ok, 1 failed or refused, 2 `--yes` missing or an argument is wrong (a command-line argument that is not valid text is refused with exit 2). It refuses what the window refuses (see "Audit fixes" below), prints the source's warnings as `WARNING:` lines before the confirmation, and runs a write test of the folder before it (it creates and removes some folders and a test file, then leaves the folder as it was). A web source that lacks the layout of any of the five archives is refused before anything is downloaded. `--cache-dir DIR` keeps the download in `DIR/mirror-<id>`, a subfolder, so it can never replace other files of `DIR`. After a verified install it saves the folder and the source (`cdn`, the `url:` address or the mirror folder) in the settings, and `--host` and `--lang` too when they were given. A local mirror folder that lacks the layout of any of the five archives is refused before anything is built, like a web source. `--install` loads the settings file first, so a saved server address that cannot be used is replaced by the default server and said once on stderr as a `NOTE:` line (the window shows the same note as a message at start-up; the Linux `--install-desktop-entry` and `--remove-desktop-entry` commands print it too). `url:` must be `https://` (plain `http://` only for `localhost`, `127.0.0.1` or `::1`, for tests). There is no command-line way to clear the download cache; the window has **Clear download cache…** in the Source menu.
Settings live in `data/` beside the program (or a per-user folder if that is not writable).
`WSLauncher.exe` is a window program, so cmd and PowerShell do not wait for its text modes and the exit code cannot be read from the prompt. In cmd run `start /wait "" WSLauncher.exe --self-check` and then `echo %ERRORLEVEL%`. In PowerShell run `$p = Start-Process -FilePath .\WSLauncher.exe -ArgumentList '--self-check' -Wait -PassThru; $p.ExitCode`. The text it prints shows only in the console it started from; add `-RedirectStandardOutput` and `-RedirectStandardError` to capture it. (Not run on Windows.) Started from Explorer with no console, a window that cannot be created shows a message box with the error. `--self-check` runs ten checks on Linux and macOS (nine on Windows) and fails on Linux and macOS when the build has no embedded game starter. The usage text ends with a copyright, no-warranty and AGPL-3.0-only notice; `--version` stays one line.
Developer helpers: `--ui-demo` (fake backend), `WSLAUNCHER_WINDOW_POS`, `WSLAUNCHER_SCREENSHOT`, `WSLAUNCHER_EXIT_AFTER_FRAMES`, `WSLAUNCHER_DEMO_SCRIPT` (its word `about` opens the About panel), `WSLAUNCHER_STAGE_MS` (finite values above 0 only, else 700), and at build time `WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD=1` (lets the setup build with an older launcher `.exe`). The launcher sets `WSLAUNCHER_START` itself on the game it starts (Linux), so Exit can find it again; never set it.

## Test

```
cargo test --workspace                                              # all tests; a few are ignored (they need the real data, the live CDN, a real FAT or btrfs folder)
cargo clippy --workspace --all-targets -- -D warnings               # also with --target x86_64-pc-windows-gnu
for t in ../community/tests/test_*.py; do (cd ../community && python3 -I "tests/$(basename "$t")"); done   # the reference installer's tests (the community folder sits beside this project); standard library only
python3 -I tools/gen_notices.py --check && python3 -I tools/test_gen_notices.py   # the notices are up to date, and the generator's own tests
tests/stage-mirror.sh <mirror> <dir with Wildstar.exe> <dir with DE/FR layouts> test-out/mirror-copy
dist/WSLauncher --install test-out/install --source mirror:test-out/mirror-copy --yes
python3 -I tests/compare_fingerprint.py test-out/install tests/fingerprint-16042.tsv    # 103 files, expects RESULT PASS
```
The latest full test result is recorded in the newest dated note in this README. Windows-only code is checked only by building and linting for `x86_64-pc-windows-gnu`; it was not run on Windows.

## Verified on 16 Dec 2026 (details in the supervisor report)

Byte-identical install (local mirror and local HTTP stand-in with a forced connection drop: 103/103 files, mtimes on 95), unit and
integration tests, clippy on both targets, both release builds, Windows `.exe` `--version` / `--self-check` / `--launch` (fake client) under
Wine in a scratch prefix, the Linux window (live pill, glowing tag, gear menu) with screenshots. NOT verified: Play with the real game
(either platform), a real CDN install, the folder picker in a real window, the Windows window itself. See notes/FAILURES.md.

## Windows installer (17 Dec 2026)
`./build.sh` now also makes `dist/WS Setup.exe` (crate `crates/wslauncher-setup`, built in Rust, no
extra installer tools). It installs for the current Windows user only (no admin): `%LOCALAPPDATA%\Programs\WS
Launcher`, a Start menu shortcut, an optional desktop shortcut and an "Installed apps" entry. It also puts `LICENSE` and `THIRD-PARTY-NOTICES.txt` next to `WSLauncher.exe` and removes them on uninstall; its question and its usage text show the licence (AGPL-3.0-only, no warranty, where to read it). Running it again
updates the launcher and keeps its `data` folder (the new launcher is swapped in by a rename; the old one is not deleted first).
Uninstall from "Installed apps": it asks whether to delete the launcher's settings, logs and downloads (the whole `data` folder, permanently); a game installed outside that `data` folder is never touched, one inside it is deleted with it. It removes `WSLauncher.exe` first, so if the launcher is open it says so and stops with `uninstall.exe` and everything else still in place. The desktop and Start menu shortcuts are removed only when they point at the installed launcher. Only one uninstall can run at a time (a second one says so and exits 1).
`uninstall.exe` with no arguments, or with only `/S`, uninstalls (it never acts as an installer); `uninstall.exe --uninstall /S` and `uninstall.exe /S` both uninstall silently. `WS Setup.exe /S` installs without questions. These are window programs, so to read their exit codes in cmd run `start /wait "" "WS Setup.exe" /S` and then `echo %ERRORLEVEL%`; in PowerShell run `$p = Start-Process -FilePath '.\WS Setup.exe' -ArgumentList '/S' -Wait -PassThru; $p.ExitCode`. A non-text argument is refused with exit 2. None of this was run on Windows.
The exe is not code-signed, so Windows SmartScreen shows "Windows protected your PC" (More info, Run anyway).

## Renamed to WS Launcher (17 Dec 2026, owner)
- Name shown to players: **WS Launcher**. Programs: `dist/WSLauncher` (Linux), `dist/WSLauncher.exe` (Windows),
  installer `dist/WS Setup.exe` (installs to `%LOCALAPPDATA%\Programs\WS Launcher`, uninstall key `WSLauncher`).
- Code: crates `wslauncher-core`, `wslauncher`, `wslauncher-setup`; app id `wslauncher` (Linux desktop entry
  `wslauncher.desktop`, icons `wslauncher-<look>`); developer variables `WSLAUNCHER_*`; User-Agent `WSLauncher/1.0`;
  per-user fallback data folder `WSLauncher` (was `NexusUnleashed/Launcher`; not migrated, so the C# launcher's data is
  left alone). The portable `data` folder next to the program is unchanged, so existing settings carry over.
- CDN option and its glowing tag: "WS Launcher CDN", neon blue to purple letters with a blue and purple glow.
- Kept on purpose: the Nexus Unleashed logo and icon artwork (the "Nexus Unleashed" look), and the
  `NexusUnleashed/ClientConnector` folder the launcher reads (made by the server's own tool).
- Checks: 362 tests passed, clippy clean on Linux and Windows, `./build.sh` exit 0, `--version` prints
  "WS Launcher 1.0.0 (linux)", menu screenshot checked, installer re-tested under Wine after the rename (silent install:
  launcher byte-identical, "WS Launcher" shortcuts and Installed apps entry; silent uninstall removed all of it).

## Server choice and Register button (17 Dec 2026, owner)

- **Server** is now two choices: **Bezgelor** (built in, always `bezgelor.com`) and **Custom** (the typed host, including `localhost` and `:port`). Saved as `ServerMode` (`bezgelor` | `custom`) next to `Host`, which now holds the Custom server. A config without `ServerMode` reads as `custom` when its `Host` is not `bezgelor.com`, so existing setups still connect where they did.
- **Register** (bottom left, across from Play) opens `https://bezgelor.com/register` in the default browser: `xdg-open`, then `gio open`, then `kde-open` on Linux; `ShellExecuteW` on Windows. If none works, a toast gives the address.
- Checked: `cargo test --workspace` 416 passed, 0 failed (2 ignored); clippy clean on Linux and Windows; `./build.sh` exit 0; demo screenshot of the new panel and button. Not checked: the real click opening a browser (not clicked here to avoid opening windows), and the Windows build on real Windows.

## Runs on older Linux (17 Dec 2026)

- `dist/WSLauncher` is now linked against glibc 2.28 with `cargo zigbuild`, so it needs only glibc 2.28 or newer (Debian 10, Ubuntu 20.04, Fedora 29, RHEL 8 and later). Before, it needed glibc 2.43 and refused to start on most distributions, Ubuntu 24.04 LTS included.
- `./build.sh` now stops if the Linux program would need a newer glibc, a version that is not a numbered `GLIBC_x.y` (such as `GLIBC_PRIVATE` or `GLIBC_ABI_DT_RELR`) or a library outside glibc, or shows another sign that glibc 2.28 could not start it: packed relocations, a symbol without a version, or an unusual interpreter (`check_glibc`). Tried on 176 programs (166 test programs built by three independent reviews, plus 10 copies of the old and new launcher): the 100 it accepts all started on glibc 2.31.
- Checked: the new program printed its version on glibc 2.31 (Steam Linux Runtime), 2.39 (Ubuntu 24.04 in Docker) and 2.44 (this machine), and the old one failed on 2.31 and 2.39; local TLS tests behaved exactly as before (TLS 1.3 and 1.2, four key-exchange groups, 50 repeat runs); `--self-check` OK; no machine paths in the program; the embedded Windows starter is byte-identical. Not checked: glibc 2.28 to 2.30 on a real system (none here; 2.28 rests on the program's version table), a full TLS session with a trusted certificate, and the window on an older distribution.

## Audit fixes (17 Dec 2026)

A deep audit found 151 issues; the fixes are in this tree. What a player or builder will notice, checked against the code:

**Install**
- A half-finished install never looks finished. Before the first game file is written the installer drops the hidden file `.wslauncher-install-incomplete` in the folder and removes it only after the finished game passes its check (including each archive's length against its layout). After a cancel, a full disk or a crash the window says "The install in this folder was not finished. Hit Install to finish it.", Play says the same and refuses, and Install accepts that folder again. A missing `ClientData`, `ClientDataEN` or `LauncherData` layout is a failed install; a missing German or French layout is a warning.
- Install (window and `--install`) refuses, before downloading anything: a folder that holds a client; any non-empty folder (make a subfolder; files a drive puts there itself do not count); the launcher's own data folder, or a folder that holds it or lies inside it; the local mirror or the download folder, or a folder that holds or lies inside them; a FAT or FAT32 folder (4 GB file limit; exFAT is not refused, because it has no such limit), or a download folder on one; a folder it cannot write to (found by a write test); a link (or, on Windows, any folder carrying the reparse-point attribute) anywhere below the game's own folders `Patch`, `Bootstrap`, `Client64`, `Client` and `Launcher`, and a folder with more than 100,000 files and folders (too many to check; the Windows part is not run on Windows); and a manifest that claims more than 256 GiB.
- The free-space check and the confirm use one figure. A web install needs about 19.3 GB (18 GiB) for the game, plus 17.7 GB for the download when both sit on one drive: about 37.0 GB. A local install needs the size of the archives the mirror's layouts give plus 0.5 GiB (about 17 to 18 GB for a full mirror), no longer a fixed 13.6 GB. The confirm texts say the client is "about 17.7 GB".
- Failed installs start with "Install failed:". The confirm shows the source's warnings. **Choose mirror folder…** also switches Source to Local mirror when the folder is ready.
- New in the Source menu: **Clear download cache…** (asks first, waits while an install runs, leaves a cache another window is using). After a good install, a one-time question offers to remove leftover downloads of other sources (100 MB or more).

**Downloads and sources**
- A Custom source must be `https://` (plain `http://` only for `localhost`, `127.0.0.1` and `::1`), and a redirect to `http://` is refused (the redirect refusal was not proven with real TLS). Only one launcher can download into a cache folder at a time (`download.lock`). A file whose size differs from the manifest fails at once with a plain message. Only network errors and 5xx, 408 and 429 answers are retried; the 12-retry limit counts failures since the download last got further than before. Cancel works within a fraction of a second; the server has 60 s to answer and 30 s for its name to be looked up. On FAT32 a 4 GB file cannot be stored and the message says to pick NTFS, exFAT or ext4. Finishing a file syncs it to disk before its marker is written (proven by code reading only, not by a power cut).
- HTTPS uses the operating system's certificate store (Windows store; on Linux the system CA bundle) and, on Windows, the Windows system proxy. The launcher does not rely on a list of certificate authorities built into the program, with one exception: a Linux system that holds no readable CA certificate falls back to the built-in roots and prints one `NOTE:` line on stderr (full certificate checking stays on; a real handshake on such a system was not run).
- A manifest is limited to 1024 entries; names that could escape the folder, Windows device names, control characters, `.part` and `.sha256` names and repeated paths (ignoring case) are refused; the version text shown is limited to 32 plain characters.

**Settings and data folder**
- The launcher never saves over a `config.json` it could not read or set aside, and says so ("The settings could not be saved, and the old settings file was left untouched."). Saves go through a synced temporary file. UTF-16 settings files are read. With no home folder at all the data goes into a private random-named folder in the temp folder, not a shared fixed name.
- The window flushes a typed address or host before closing; Escape in the address field throws the edit away.

**Linux**
- Proton's files go to `~/.local/share/WSLauncher` when the data folder's drive refuses symbolic links (FAT, exFAT, some NTFS mounts); the player is told once. A Proton on a `noexec` drive is labelled and not picked. A failed automatic GE-Proton download is not repeated in the same run. An unpack error names its cause.
- Exit closes only the games this launcher window started (marked with `WSLAUNCHER_START`) and no longer runs `wineserver -k`. A process of that start still running five seconds after the polite request (an idle Wine helper such as `winedevice.exe` can ignore it) is killed. `proton.txt` and `launch.log` are each kept to about 4 MB. The desktop entry refuses a launcher path with a line break and escapes `Exec` and `Path`.
- The client search goes breadth first, six folders deep at most, never follows links, and finds the shallowest client under the chosen folder.

**Window**
- On a screen shorter than the window the content zooms down to fit (not below half size). The keyboard zoom is off. Register ignores a second click within one second. System fonts supply CJK, Korean, Arabic, Hebrew, Thai and Devanagari glyphs; a folder name that is not valid text is refused. Pasting into the address and host fields on Linux uses eframe's clipboard support (added for Wayland; no real paste was tried). The CDN tag glow uses far fewer text copies.

Checks recorded by the integration run of 17 Dec 2026 (round 4: fmt 0; `cargo test --workspace` 0 with 788 passed, 0 failed, 5 ignored, and 792 passed after the certificate-wording change of the same day (F22), and 799 passed after the command-line cache command (F23); the earlier round was 392 + 260 + 1 + 6 + 78 + 21 tests passed, 0 failed, 5 ignored by design); `cargo clippy --workspace --all-targets -- -D warnings` 0 on Linux and on `x86_64-pc-windows-gnu`; the community tests (70) pass; `gen_notices.py --check` and its tests pass; `./build.sh` exit 0 (glibc 2.28 gate, resource check and the privacy check of the programs passed). `python3 docs/sync_docs.py --check` was red after these fixes until the maps were updated; see notes/FAILURES.md for its current state.

Not verified, stated plainly: everything on real Windows; real FAT, exFAT, ntfs-3g and noexec mounts; real Proton or Wine (including that Wine passes `WSLAUNCHER_START` on); a real desktop menu; the window on a real short screen; the real CDN and real HTTPS through the system store; a power cut. The desktop portal's folder dialog is not ended when the launcher closes (only `kdialog` and `zenity` are). See notes/FAILURES.md.

## Known limits

- `config.json`: unknown keys are dropped on the next save. ProtonPrefix has no control in the window; set it by editing `config.json` by hand. With it blank, the prefix is `data/proton` only when the data folder accepts symbolic links.
- A headless `--install` stops on Ctrl+C like any program. A web download resumes next time. A folder where a build was stopped carries the hidden marker `.wslauncher-install-incomplete`, and the same install command accepts it again; a folder that holds the client and no marker is refused.
- `--self-check` prints local paths (the program and the data folder). Check its output before pasting it in public.
- `uninstall.exe --uninstall /S` returns as soon as the uninstall has started. The removal finishes a moment later, so do not treat exit code 0 as proof that it finished. Whether the uninstaller's first question opens in front of Windows Settings, and whether a second Uninstall click is blocked, was not tried on real Windows.
- Silent mode (`/S` or `--silent`) shows no questions and no message boxes, and reports failure through a non-zero exit code.
- A silent install adds the desktop shortcut.
- A silent uninstall keeps the data folder.
- Answering Yes to the uninstaller's data question deletes the whole data folder next to the program (settings, logs, downloads). A game folder you chose outside that data folder is never touched.
- The old `nexus-unleashed.desktop` menu entry (from the earlier launcher) is removed on every start; `--remove-desktop-entry` also removes the old `nexus-unleashed` icons.
- The `WSLAUNCHER_*` developer variables are also read by the normal program, so never leave them set.
- `config.json` and `data/logs/proton.txt` contain folder paths, and so your user name. The first line of the Proton log shows your home folder as `~`, but Proton's and Wine's own messages below it can show full paths. Check them before pasting them in public.
- The About panel and the usage text name the copyright holder: "Copyright (C) 2026 ChaosFox" (the owner's decision, 18 Dec 2026).

## Credits

WS Launcher is made in close collaboration with Kaihanga.

## Licence

WS Launcher is free software under the GNU Affero General Public License v3.0 only (`AGPL-3.0-only`), the same licence as the Bezgelor server (https://github.com/jrimmer/bezgelor); the owner chose it on 17 Dec 2026. The full text is in [LICENSE](LICENSE), copied unchanged from the Bezgelor repository. Eight font files are built into the programs: Noto Sans (Regular, Bold, Black) and Noto Sans Mono (Regular, Bold) under the SIL Open Font License 1.1 (`assets/fonts/LICENSE-OFL.txt`), Hack Regular under the MIT and Bitstream Vera licences, Ubuntu Light under the Ubuntu Font Licence 1.0, and egui-icons under the MIT licence; egui's emoji fonts are not built in. The website's fonts are WOFF2 subsets of the Noto fonts (modified versions, see `docs/assets/fonts/LICENSE-OFL.txt`). `THIRD-PARTY-NOTICES.txt` carries the notices of every Rust crate in the programs (221 crates, 176 distinct licence texts), the Rust standard library, the fonts, the MinGW-w64 runtime, the compiler runtimes and the glibc start files and `stat` wrappers that zig links into the Linux program (LGPL-2.1-or-later with the linking exception). The logos and icons (the Nexus Unleashed and Bezgelor looks) are not covered by this statement; their terms are not recorded here yet. WildStar and its game data belong to their owners.

When the programs are published (for example on a GitHub Releases page), attach `THIRD-PARTY-NOTICES.txt` together with `LICENSE` next to `WS Setup.exe`, `WSLauncher` and `WSLauncher.exe`, and link the source code of that exact version, as the AGPL asks of anyone who passes the programs on. Both files are in `dist/` after `./build.sh`, and the Windows setup installs them beside the launcher. Rebuild the notices offline with `python3 -I tools/gen_notices.py` after any change to `Cargo.lock` or the fonts (`--check` only checks). The notice for the glibc start files is part 7 of `THIRD-PARTY-NOTICES.txt` (see notes/FAILURES.md O18 for what was and was not checked).

## Documentation

- [CODE_MAP.md](CODE_MAP.md): the internal map for contributors. Every file, every module with line numbers, who calls what,
  the data folders the programs write, the install pipeline end to end and step-by-step walkthroughs (Play, Install, Exit...).
- [API_MAP.md](API_MAP.md): the caller contract. The public API of `wslauncher-core`, every command-line flag of the launcher and
  the installer, every `WSLAUNCHER_*` variable, the `config.json` keys, the CDN HTTP contract and the on-disk formats.
- [docs/index.html](docs/index.html): the website, live at https://chaosfox26.github.io/ws-launcher/ (downloads, install steps,
  the gear menu, help). One static page; the workflow `.github/workflows/pages.yml` at the top of the repository publishes it:
  see [docs/README-pages.md](docs/README-pages.md). Programs are on the GitHub release page (v0.1); the top-level README links them.
- `python3 docs/sync_docs.py --check` fails if the maps or `docs/catalog.js` no longer match the source. It cannot be combined with `--report` (exit 2). A catalog with Windows line endings is not drift (`.gitattributes` keeps these files on LF). The check blanks comments in `.rs` files before it looks for a symbol, compares struct, enum and trait signatures including their bodies (`/* ... */` or `...` in a Signature cell is a wildcard), reports malformed line references (an en-dash range, `L120`, `path#L120`, `path: 12`) and `path:line` written without backticks, and reports a Rust file with unclosed brackets as "unbalanced brackets" instead of hanging.
