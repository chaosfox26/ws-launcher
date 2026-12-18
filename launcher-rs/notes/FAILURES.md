# Failures and open items (launcher-rs)

One entry per failure: date, what, why, evidence, tried, next, status. Newest first within each group.

## Open (not fixed, or not verified)

### O1. Play was never run (by design). Status: PASSED on the Linux Proton path (18 Dec 2026); the Windows direct Play path NOT RUN
- Date: 16 Dec 2026. What: neither the Linux Proton Play path nor the Windows direct Play path has started the real game.
- Why: owner rule (one game launch, run by the overseer with the owner). Evidence: command specs are unit-tested
  (`platform::linux::play`, `platform::windows`), and the Windows `--launch` helper was proven under Wine against a harmless
  fake client (command line began with `/auth`, working folder `Client64`, exit code passed through).
- 18 Dec 2026 (the owner allowed the test, F24): the real game was started from the launcher's Play button through GE-Proton11-19 and reached its login screen; closing the launcher ended it. That test found and fixed a leftover Wine process on exit (F24). Not run: the Windows direct Play path, logging in, gameplay.

### O2. Real CDN install not run. Status: PASSED (18 Dec 2026, F24)
- What: the 17.7 GB download from the real CDN. Why: overseer's job. Evidence in its place: the same install over a local
  HTTP stand-in serving the real 16 files (manifest identical to the real `manifest.json`), including one forced connection
  drop at 5 GB, gave 103/103 identical files. 18 Dec 2026: the real install ran, from the real CDN, in the real window: 17.6 GB downloaded at about 246 MB/s and the client built in about 1 min 50 s in all (F24). Status: PASSED.

### O3. Folder picker never opened in a real window. Status: PASSED for the portal dialog (18 Dec 2026, F24)
- What: the system picker (xdg-desktop-portal via rfd) was never seen in a real window. 16 Dec 2026: a backup was added
  (`ui/app.rs` `pick_folder`): with no session bus, or when the portal returns in under 0.5 s (it could not have been
  shown), `kdialog` and then `zenity` are tried. Status: UNVERIFIED in a real window (neither path has been clicked).
  17 Dec 2026: the picker moved to `ui/folder_dialog.rs`; a `kdialog` or `zenity` child is now ended when the window closes
  or the question times out, but the portal dialog cannot be ended (see O17).
- 18 Dec 2026 (F24): Install opened the system folder dialog (KDE's xdg-desktop-portal one) in the real window, titled "Choose the folder to install into. An empty folder is expected."; the test folder was chosen with Open and the install went on. The `kdialog` and `zenity` backups were not needed and were not run.

### O4. Windows window: transparency, DPI scale > 1, title-bar drag not seen
- What: the rounded transparent corners depend on winit/glow alpha on Windows. Evidence: only the Linux window was seen
  (Xwayland). Next: if corners are black on Windows, fill the ledge with `#141519`. Status: UNVERIFIED.

### O5. Window position on DP-3 not independently confirmed. Status: CONFIRMED (18 Dec 2026)
- What: the window check asked for position 100,1500 under Xwayland (inside DP-3's rectangle 0,1440 2560x1440); no tool
  reported the output the window landed on. Status: requested, not confirmed.
- 18 Dec 2026: confirmed. The demo and the real launcher window were placed on DP-3 (X11 windows with Xlib, Wayland windows with a throwaway KWin script) and captured from that output with the desktop control tool (F22, F24).

## Fixed during this build

### F1. build.sh failed on the first run: `--remap-path-prefix must contain '='`
- Why: `RUSTFLAGS` is split on spaces and this folder's path contains spaces. Fix: `CARGO_ENCODED_RUSTFLAGS` (0x1f separated)
  in `build.sh`. Evidence: `build.sh` then built both targets (exit 0). Status: fixed.

### F2. `cargo clippy --all-targets --target x86_64-pc-windows-gnu` failed
- Why: a controller test used `std::os::unix` without `cfg(unix)`; `ProtonOption` import unused on Windows; `PlayRequest`
  fields only read on Linux; `libc` was a dependency of core on every target. Fix: cfg gates in `controller/tests.rs`,
  `platform/mod.rs`, `nexus-core/Cargo.toml`. Status: fixed, clippy `-D warnings` clean for both targets.

### F3. Windows data root showed `\\?\Z:\...`
- Why: `canonicalize` on Windows returns the verbatim form. Fix: `portable::strip_verbatim` (plain drive paths only; UNC kept), with a test. Status: fixed.

### F4. The frozen local mirror gives 100 files, not 103
- Why: it has no `Wildstar.exe`, `ClientDataDE.layout` or `ClientDataFR.layout` (they exist only beside it / in `launcher-linux/cdn`).
  The installer installs the rest and warns loudly; the headless check exits 1 on the missing archives. Fix: `tests/stage-mirror.sh`
  builds a scratch mirror (symlinks to the big files) that gives all 103. Status: workaround documented; not a launcher bug.

### F5. The privacy gate reports build output
- What: `target/` and `test-out/` contain compiler dependency files with local paths; the gate scans them (it does not skip `target/`).
  Fix: both folders are deleted before the gate runs; `build.sh` recreates `target/`. Status: handled in the finish routine.

### F6. Owner's rulings of 16 Dec 2026 (Exit, 4xx, desktop entry) and a racy test
- Exit now closes the game this launcher started: Linux runs `wineserver -k15` for that prefix (bounded 5 s), then
  SIGTERM to the exact pids whose process group is the Play `setsid` and whose environment has that
  `STEAM_COMPAT_DATA_PATH`; Windows keeps the process handle and calls TerminateProcess if it is still running.
  Proof: `platform::linux::play::tests::stop_started_ends_only_the_started_group` (a stand-in game is stopped, a second
  one is untouched) and `controller::tests::close_stops_the_games_this_launcher_started`. Not run with the real game.
- A 4xx download answer other than 408/429 now fails at once (was 12 retries, about 4 minutes of waiting; the old figure "about 6 minutes" was wrong, corrected 17 Dec 2026; old O6). Proof:
  `a_missing_file_fails_at_once_without_retries`; 503 and 429 still retried (two tests).
- The desktop entry is rewritten on every start while both launchers exist: already the behaviour, kept.
- `a_proton_download_blocks_installs_and_other_downloads_and_cancel_ends_it` failed 2 runs in 8. Why: it read the
  fake's call counter before the job thread had reached the download. Fix: wait (bounded 5 s) for the first call;
  the assertion (exactly one download) is unchanged. Evidence: 12/12 passes after. Status: fixed.


### F7. Windows installer (17 Dec 2026): Linux clippy failed on the new crate
- Why: `nexus-setup`'s `plan` module is used by Windows-only code, so on Linux only its tests use it and clippy
  `-D warnings` reported dead code. Fix: `#[cfg_attr(not(windows), allow(dead_code))]` on `mod plan` (the launcher
  marks its Windows-only fields the same way). Evidence: clippy clean on both targets after. Status: fixed.
- Installer tests (Wine, throwaway prefix): silent install (launcher byte-identical, both shortcuts point at it,
  "Installed apps" entry complete), installed launcher `--version` OK, re-run as update keeps `data`, silent uninstall
  removes exe, uninstaller, shortcuts and registry entry and keeps `data`, the temp uninstaller deletes itself, a
  wrong folder is refused (exit 1, nothing deleted), the clickable install shown on DP-3 ended with the launcher
  started from its install folder. NOT tested: real Windows (SmartScreen, Defender, Start menu search), the
  clickable uninstall with "also delete data". The exe is not code-signed, so Windows will warn on first run.

### O7. Privacy gate blocks the whole folder while `dist/data` exists (17 Dec 2026). Status: OPEN, by design
- What: the gate reported 432 confirmed + 2 suspected "personal_email" hits, ALL in `dist/data/protons/GE-Proton11-19-x86_64/`
  (upstream author credits in Proton's X11 locale and espeak-ng files), 0 anywhere else. `dist/data` is the launcher's
  own runtime folder from the owner's test run (config with local game paths, 1.6 GB Proton, cache): never source.
- Evidence: `starcode.py --project . --scope crates|tests|spec|assets privacy gate` all allowed, 0 confirmed.
- Rule: never publish, zip or upload `dist/data`; share only `dist/WSLauncher`, `dist/WSLauncher.exe`, `dist/WS Setup.exe`
  and `LICENSE` (names updated after the 17 Dec 2026 rename). Not deleted: it holds the owner's working launcher settings and Proton.

### F8. Verification and fix round of the 61 documented findings (17 Dec 2026). Status: fixed, with known limits
- What: the docs supervisor listed 61 findings (API_MAP section 9) while documenting. 7 reviewers checked them
  against the source: 52 confirmed, 9 partly right, 0 wrong. Ruled: 17 code fixes, 14 comment/doc fixes, the rest
  by design or known limits, 2 for the owner (licence, accessibility). 6 workers fixed them in disjoint files, test
  first; then an independent review (4 reviewers, 4 refuting verifiers) found 18 more confirmed problems in the
  changes (for example the seeded HostName was stored raw, redirect loops were still retried, the menu's Install row
  skipped the double-click guard); all fixed.
- Failures seen on the way: (1) the Wine check showed a silent `uninstall.exe --uninstall /S` from a wrong folder
  returning 0; cause: the refusal happened only in the %TEMP% copy; fix: refuse before copying (now rc=1).
  (2) While workers edited in parallel, 5 controller tests failed in a mid-run full test; cause: another worker's
  unfinished edit; the integration run afterwards was green. (3) A few new tests were written together with their
  fix and not seen failing first (the 304 status test, manifest device-name rule, extra device names); the others were.
- Evidence (fresh, final code, after the licence change): `cargo fmt --check` clean; `cargo test --workspace`
  416 passed, 0 failed, 2 ignored; clippy clean on Linux and x86_64-pc-windows-gnu; `./build.sh` rc=0; silent setup
  checks under Wine (install, wrong-folder refusal rc=1 with no temp copy, real uninstall, unknown argument rc=2).
- Known limits left on purpose: TLS/certificate errors are still retried; a silent real uninstall returns 0 as soon
  as the removal has started; old `nexus-unleashed*` icons are removed only by `--remove-desktop-entry`.

### O8. Owner decisions still open (17 Dec 2026). Status: OPEN
- Accessibility (finding 60): no screen-reader bridge, limited keyboard use, some text below 4.5:1 contrast.
- DECIDED 18 Dec 2026: the copyright holder is ChaosFox (About panel, usage text, website). Before that: the About panel's copyright line (`ui/logic.rs` `ABOUT_LINES`) and the usage text said "the WS Launcher authors" /
  "contributors": no holder's name is recorded and none was invented. The owner decides the line (one-line change).
- Whether to take on a child-process folder picker so the desktop-portal dialog can be ended on close (O17), and
  whether install should also refuse exFAT (it does not: exFAT has no 4 GB limit; Proton cannot use it for its prefix,
  which the launcher handles by moving Proton's files, F18).
- Artwork terms: the code is now AGPL-3.0-only (owner, 17 Dec 2026; `LICENSE` copied unchanged from the Bezgelor
  server repository), but no terms are recorded for the Nexus Unleashed and Bezgelor logos and icons.

### O9. New Windows paths checked only under Wine (17 Dec 2026). Status: OPEN
- Not run on real Windows: the setup's silent mode and early refusal, the uninstaller's self-delete after a box,
  Register through ShellExecuteW, Exit through TerminateProcess. Wine runs and both clippy targets pass.
- 17 Dec 2026 (fix campaign): every Windows change it made is in the same state, see O13.

### F9. 316 leftover Wine processes from an earlier session (found 17 Dec 2026). Status: fixed
- What: 316 processes (services, svchost, plugplay, rpcss, explorer, winedevice; about 1.3 GB) were still running from
  16 Dec 2026 with a Wine prefix in another Claude session's scratch folder; their wineserver was already gone.
- Fix (owner's request): stopped by exact PID, each re-checked against that prefix first: 314 ended on SIGTERM,
  2 needed SIGKILL, 0 left. The owner's own `~/.wine` processes (42) were not touched.
- Prevention: every Wine check ends with `wineserver -k` for its own prefix and a check that no process of that
  prefix is left (both Wine checks today did this and left nothing).

### F10. Code maps went stale after the fix round; the docs check missed bare line numbers (17 Dec 2026). Status: fixed
- What: after the fix round `docs/sync_docs.py --check` reported 1617 errors (layout 28, symbols 598, references 928,
  API parity 63). One map writer brought both maps up to date: 0 drift, 70 files, 1777 items, 14 walkthroughs,
  1948 references; section 9 now gives every finding a status (Fixed 31, By design 18, Known limit 22, Owner
  decision 1). An independent checker then found 4 more errors, all fixed: a wrong description of a 200 answer to a
  resume request, a wrong status label on row 47, and two stale BARE line numbers ('lines 610 to 624' and the
  controller test-group ranges).
- Why the tool missed two of them: it checks only backticked `path:line` references (file, range and the named item
  on that line); a plain 'line 123' in prose is never checked. 42 such numbers were left in the maps.
- Fix: all 42 bare numbers became checked references (23 points, 14 ranges cited by their first and last item,
  1 cut to its first line, 4 rephrased because they were not source lines); none was stale. New check group
  "9 bare line numbers" in `sync_docs.py` rejects any new one (6 self-test cases). An independent checker proved it
  on a scratch copy: planted bare numbers are flagged (exit 1, catalog not written), backticks and fences are
  exempt, and 4 deliberately wrong references were caught. It also found 2 wording errors in section 9 (row 16
  said three tests instead of two; row 46 misquoted a SPEC heading), both fixed.
- Evidence (fresh): `--self-test` OK; `--check` OK (0 drift): 70 files, 1777 items, 14 walkthroughs, 1979 references.

### F11. Design-tool cache in the project holds this computer's folder path (17 Dec 2026). Status: contained
- What: the design hook writes `.impeccable/hook.cache.json` in the project root with absolute local paths (they
  include the account name). Not published (no git repo, nothing pushed). Fix: `/.impeccable/` added to `.gitignore`
  so it can never be committed; the scoped privacy gates do not read it.

### F12. Website: the skip link's hover text was unreadable (17 Dec 2026). Status: fixed
- What: `a:hover` (light blue) beat `.skip`, so the keyboard skip link showed #7fe3ff on its green background (1.5:1).
  Fix: `.skip:hover{color:var(--go-ink)}`; checked live in the browser (#0f2400 on #78c22a).

### O10. Deep audit found 151 confirmed issues; fix campaign run on 17 Dec 2026. Status: PARTLY FIXED (open parts: O11 to O16 and O19, all needing real Windows, real drives or the real data; O17 decided, not built; O18 has one open point; O21 closed)
- Report: `../AUDIT-WS-Launcher-2026-12-17.md` (beside this folder, not inside it, so it is not published with the
  source while issues are open). Read-only audit, 37 agents in two stages, every finding checked by a verifier.
- Distinct confirmed issues: critical 1, high 2, medium 32, low 92, info 24; plus 3 uncertain and 2 refuted.
- Campaign (owner's order "Fix everything the audits found", 17 Dec 2026): wave 1 ran 11 lanes (reference installer,
  docs tool, core net, core formats, core install, core config, setup, Linux, window, command line and Windows,
  release), each with a worker, an independent review and a repair: 134 items, 120 fixed, 13 partly fixed, 1 needed
  no change (41 agents, 0 errors). An integrator then built and tested the whole tree and fixed what broke between
  lanes (F17). Wave 2 ran two more lanes (controller and command-line install wiring; download security and
  clipboard) and a second integration. Per-item results of wave 2 are in the lane logs, not repeated here.
- The eleven "Fix first" items: #1 reference installer path escape: fixed (names and paths checked like the
  launcher, marker file, retry rules; 70 tests). #2 a stopped install looks finished: fixed (marker file
  `.wslauncher-install-incomplete`, window, Play and `--install`). #3 glibc: F15. #4 client search: fixed (depth 6,
  no links, one answer remembered per folder). #5 Windows proxy and certificate store: fixed in code (all HTTP agents use
  the system verifier; the Windows part is O13, real HTTPS is O15). #6 plain http sources: fixed (https only, http
  for this computer only). #7 uninstaller order: fixed in code (O13). #8 short screens: fixed in code (O16).
  #9 FAT/exFAT Proton: fixed with a fallback folder (O14). #10 notices: fixed (`THIRD-PARTY-NOTICES.txt`, 221 crates,
  shipped in `dist/` and by the Windows setup). #11 build paths: fixed (remap list from the real homes, strings gate).
- Wave 4 (last round, 17 Dec 2026) closed what was still open in code: config-7, install-8, cli-build-4 and
  cli-build-8, the Linux certificate fallback, the leaking test temp folders (F20), the proof for O17 (shutdown only)
  and the glibc start-file notice (O18). Still open after wave 4: O11 to O17 (never run for real or by design),
  O19 and the flaky controller test (O21). The map check (O20) is green again. Windows parts are NOT RUN.
- "Fixed" means the lane's tests passed, an independent reviewer agreed, and the integrator's full build and tests
  passed (INTEGRATION.md of the campaign); the Windows, drive and window parts carry the NOT RUN notes below.

### O11. Not run during the deep audit or the fix campaign (17 Dec 2026). Status: OPEN
- Real Windows; a real FAT32 or exFAT mount (emulated only); Wine, Proton or the game; the network, TLS, the CDN and
  GitHub; the launcher window (headless runs only); a real power cut; real disk or USB read errors. Findings in
  those areas rest on code reading plus emulation, and the report marks them so. The campaign could not run them
  either: its rules forbid a GUI, Wine, Proton, the game and the network (127.0.0.1 only), and this PC has no
  Windows and no root for loop mounts. Details per area: O13 to O16. A Linux system with a glibc older than 2.31 was
  never available (F15).
- Rule conflict, stated plainly: the standing rule says workers run on Sonnet; the owner ordered Opus 5.5 at max
  effort for the audit only, and that is what ran. The fix campaign ran on Sonnet 5.5 high.

### O12. Items reported "partly fixed" after wave 1, and one still open (17 Dec 2026). Status: OPEN
- Wine run (17 Dec 2026, F22): windows-setup-1, -2, -4 (uninstall order, self-delete, shortcut removal), the second
  install over the first (the free-file case of -5) and the redirected start of -8 ran under Wine 11.23 in a
  throwaway prefix and behaved as designed. This is Wine, not Windows: they stay NOT RUN on real Windows, and the
  locked-file case of -5, -7, -9, -10, -14 and every window or message box were not exercised.
- config-7: FIXED in wave 4. The controller now says the startup notes (a replaced unusable server address) once as
  a toast when the window starts; `--install` and the Linux desktop-entry commands print them as `NOTE:` lines on
  stderr, once per run. Tested with the controller's toast; a real window showing the note was NOT RUN.
- config-11: a launcher started from a mapped network drive saves a verbatim UNC path. The string logic is fixed and
  tested on Linux; the audit's own test (run the Windows build from a mapped drive) was NOT RUN. Uncertain item.
- windows-setup-9 (Register's `ShellExecuteW` without COM set-up with a DelegateExecute default browser) and
  windows-setup-10 (where the uninstaller's first question opens, and whether a second click is blocked): code
  fixed, effect NOT RUN on Windows; both stay uncertain items.
- windows-setup-11: the setup's and the launcher's `build.rs` now fail when `windres` runs and fails (the integrator
  did the launcher's); only a missing `windres` is tolerated by `build.rs`, and `build.sh` checks the resources of
  both programs afterwards. Wave 4 forced it with a fake failing `windres` for both `x86_64-pc-windows-gnu` builds:
  both stop with a clear message (exit 101); with no `windres` at all both only warn and `build.sh`'s resource check
  stops a build without resources. Proven in debug builds; nothing ran on Windows.
- install-8 and fs-kinds-2: `install()` refuses FAT and FAT32 only (exFAT has no 4 GB limit, so that text would be
  false). The window and `--install` now also refuse a FAT cache folder and an unwritable folder (wave 2). install-8
  was FIXED in wave 4: links nested anywhere below `Patch`, `Bootstrap`, `Client64`, `Client` and `Launcher` are
  refused (a walk of at most 100,000 entries; more is refused with its own message; an unreadable folder is refused).
  Proven on Linux with symbolic links. NOT RUN on Windows: junctions are handled by treating a folder with the
  reparse-point attribute as a link, but whether std's `is_symlink` covers junctions is unconfirmed (std source not
  installed here), and any other reparse-point folder (for example a cloud-sync placeholder folder) is refused too:
  that fails safe, writes nothing and names the folder. NOT TESTED: the "more than 100,000 entries" message itself
  (the limit is tested with a small value). Also fixed in wave 4: cli-build-4 (a local mirror folder that lacks a
  required layout is refused before anything is built) and cli-build-8 (`--install` saves the source too, F18).
- linux-4 and linux-9: Exit finds the game by its `WSLAUNCHER_START` marker. Proven with stand-in programs; NOT RUN
  with real Proton or Wine (it relies on them passing the environment to child processes).
- formats-10 (and formats-11): wave 1 reported them partly fixed; the later repair notes say the remaining messages
  are escaped and cut at 120 characters and the version text is limited to 32 plain characters. NOT re-checked by
  the docs update.
- player-docs-accuracy-6 and cli-build-20: finished in wave 2 (17.7 GB texts and their pinned tests; the free-space
  test now injects a figure and fails loudly when the real reading is 0). Listed because wave 1 called them partly fixed.
- cli-build-17: the build is repeatable only with the same toolchain, settings and folders (identical files on repeat
  runs); not claimed across machines or with a different `CARGO_HOME`, and a clean-target build was not compared.

### O13. Windows changes of the fix campaign: NOT RUN on Windows (17 Dec 2026). Status: OPEN
- Everything in `crates/wslauncher-setup/src/win.rs` (named mutex, shortcut targets, system folder lookup, topmost
  boxes, rename over a running file, uninstall order, the message box for arguments that are not text), the message
  box for a window that cannot be created, `CONOUT$` sharing, handle dropping in `play.rs`, COM set-up before
  `ShellExecuteW`, the application manifest at load time ("Windows 10 or later"), the Windows data-root fallback, a
  locked-file rename, FAT/FAT32 detection with `GetVolumeInformationW`, junction handling in the client search, case
  folding and Windows device names, `File::try_lock`, `ErrorKind::FileTooLarge` (whether Windows reports the 4 GB
  overflow as that or as a full disk is not known), the Windows certificate store and the Windows system proxy.
- Evidence in place of a run: both clippy targets pass with `-D warnings`, `WSLauncher.exe` and `WS Setup.exe`
  build and link for `x86_64-pc-windows-gnu`, source-text tests, and reasoning from the API contracts. Next step: the
  owner's run on real Windows 10 and 11. Status: NOT RUN.

### O14. Linux drive and Proton cases of the fix campaign: NOT RUN for real (17 Dec 2026). Status: OPEN
- Real FAT, exFAT, ntfs-3g (`windows_names`) and `noexec` mounts need root; the behaviour is covered by injected
  probes, read-only folders, a `/proc` cross-check, and one read-only check on this PC's own vfat boot partition.
  Real Proton and Wine (including whether Wine passes `WSLAUNCHER_START` to every child; see the two updates below), a second launcher window,
  a real desktop menu entry (checked with `desktop-file-validate` and GLib only), and a Linux system with glibc
  2.28 to 2.30 were not available. A launcher folder with a literal `%` in its name is still not accepted by GLib's
  own loader. Status: NOT RUN.
- Update (F22): system Wine 11.23 passed `WSLAUNCHER_START` to every process one run started (cmd.exe, start.exe,
  ping, services, explorer and the Wine server, 11 processes). Real Proton and a Wine server that was already
  running before the game started (its older processes do not carry the marker, by design) were not tried.
- Update (F24): real GE-Proton11-19: all 15 processes of a Play carried the marker, and closing the launcher left one `winedevice.exe` behind that ignored SIGTERM; fixed with a hard kill after a 5 s grace period and verified again with the real game.

### O15. Network and disk behaviour of the fix campaign: not proven for real (17 Dec 2026). Status: OPEN
- Update (F22): a real HTTPS handshake with the shipped Linux program against a loopback TLS server now ran: the test
  CA in the store was accepted, another CA was refused, an empty store fell back to the built-in roots and still
  refused the unknown CA, and a wrong host name was refused. The real CDN and the Windows store and proxy are still NOT RUN.
- Real HTTPS through the platform verifier and the system CA bundle (no TLS server offline); the refusal of an
  https-to-http redirect over real TLS (proven by the agent flag, a forced https-only agent and ureq's source); the
  4 GB FAT32 limit (emulated with `RLIMIT_FSIZE`, same `EFBIG` path); net-11 (a finished file with a zeroed tail after a
  power cut) is mitigated by the sync order (hash, sync part, marker through a synced temp file, rename, folder sync)
  but unverified on a real power cut or an NTFS machine; a body with neither `Content-Length` nor chunking that ends
  early cannot be told from a dropped connection (it is retried, bounded by the 13-request limit). Behaviour change to
  know: on Linux the launcher trusts the system CA bundle; since wave 4 a machine that holds no readable CA
  certificate falls back to the roots built into the program with one `NOTE:` line on stderr (full verification
  stays on). The fallback is proven with stand-in certificate stores (empty, broken, present); a real handshake on a
  system without CA certificates was NOT RUN. Status: NOT RUN against the real network.

### O16. Window changes of the fix campaign: not seen in a real window (17 Dec 2026). Status: OPEN
- Update (F22): the window opened on DP-3 in a real session and was clicked through on the X11 and the native Wayland path: the About / Licences panel, the Source panel with "Clear download cache...", pasting into the address field and the glyphs of six scripts all work. Still NOT RUN in a real window: the short-screen fit, the keyboard-zoom-off, the Register second-click guard.
- ui-render-6 (short-screen zoom and window resize: proven by headless runs at 1024x617 and other sizes; Wayland may
  refuse the resize request; below half size the footer stays cut off), ui-render-9 (the glow now uses at most 64
  text copies per layer; its look on a real GPU was not seen), ui-state-10 (events while the window is minimized or
  covered), ui-render-4 (system fonts for CJK, Korean, Arabic, Hebrew, Thai and Devanagari: Linux proven with real
  glyph tests, the Windows font file names come from memory), the new About panel, the Source menu's **Clear download
  cache…** button and the new texts (never shown in a window), a real `kdialog` or `zenity` dialog (stand-in programs
  were used), and clipboard paste on Wayland and X11 (eframe's `clipboard` feature was added; no real paste tried).
  Status: NOT RUN.

### O17. The desktop-portal folder dialog is not ended when the launcher closes (17 Dec 2026). Status: DECIDED, child-process picker not built; dialog after exit NOT RUN
- What: rfd 0.18 gives no handle to cancel the portal request, so only the `kdialog` or `zenity` fallback child can
  be ended on close or on a timed-out question. A late answer from the portal dialog is dropped. The process still
  ends. Next step: a child-process folder picker (touches `cli.rs`), the owner's decision (O8).
- Proof (wave 4): shutdown and the late answer are PROVEN by tests: closing the window does not wait for a picker
  that never returns (the exit takes under 3 s, with a stand-in picker); the controller ends in under 10 s with a
  question left open and the late answer is ignored (nothing saved, nothing written); a late answer after a
  timed-out question changes nothing. Each test was mutation-checked (it fails when the behaviour is broken). NOT
  changed and still open: the portal dialog itself stays on screen after the launcher exits.
- Decision (17 Dec 2026; the owner left it to the overseer): no child-process folder picker. rfd 0.18 opens the
  Linux portal dialog over its own D-Bus connection (it loads libdbus itself, `backend/xdg_desktop_portal/portal/`),
  and the dialog belongs to the portal service, not to the launcher. A child process that is killed only drops its
  bus connection, exactly as the launcher does when it exits, so a child picker cannot change the exit case. What
  ends a portal dialog is the portal's `Request.Close`, which "ends all related user interaction (dialogs, etc)"
  (xdg-desktop-portal docs); rfd does not hand out the request, so calling it needs a D-Bus client of our own. The
  portal also tracks clients that leave the bus (documented); whether it then closes their dialogs on its own is
  NOT verified here and NOT RUN (it needs a real window). A child picker would add only the case of a question
  that timed out after 30 minutes while the launcher keeps running, and only if the portal does close a departed
  client's dialog, at the cost of the dialog no longer having the launcher window as its parent. A late answer in
  that case is already ignored (proven). Reopen if a real run shows the dialog staying after the launcher exits;
  the fix then is `Request.Close` for the open request, not a child process.

### O18. Notice for the glibc start files (17 Dec 2026). Status: FIXED in wave 4 (one open point)
- Fixed: the finished Linux program contains `_start`, `.note.ABI-tag`, `__libc_csu_init`, `__libc_csu_fini` and five
  `stat` wrappers from zig's glibc 2.33 and 2.32 variants (LGPL-2.1-or-later with the linking exception). Part 7 of
  `THIRD-PARTY-NOTICES.txt` now names them with the licence text (`licenses/LGPL-2.1.txt`,
  `licenses/glibc-start-files-header.txt`), generated by `tools/gen_notices.py` (19 tests). The object list was read
  from the finished program and from a test link with the same zig; the real program was not relinked for it. If the
  glibc floor moves to 2.34 or later, redo the list. Open point, not a defect: `csu/init.c` (LGPL without the
  exception) is judged empty in the program, shown on a fresh test link only, so it is not named.
- Was: the Linux program also links glibc's start files (`crt1.o` and similar) through zig, which carry an LGPL
  notice. No licence text for them was installed on this system outside zig's source tree, so the notice had not been
  checked or added. The file does cover MinGW-w64, winpthreads and the static libgcc
  (GPL-3.0-or-later with the GCC Runtime Library Exception 3.1), the compiler runtime and the fonts. Not run on
  Windows: the MinGW notices describe the `.exe` files from their strings and import table.

### O19. Real-data checks not made (17 Dec 2026). Status: NOT RUN
- `dist/data` and `restored/` were off limits, so the real 16042 `.index` files were not run against the new limits
  (paths at most 512 bytes, no two paths equal when capital letters are folded, file count at most file size / 56, no
  forbidden characters), and the real `manifest.json` was not run against the new rules (exact spelling of
  `blocks.pack`, `blocks.idx` and the two `.bin` pointers; a version of 1 to 32 plain characters; at most 1024
  entries). Evidence in place: tests on stand-in data of the same shape. Next step: one run against the real
  mirror by the owner, or a check of copies the owner provides. The ignored `REAL_MIRROR` test was edited to the new
  rule and not run.

### O20. Code maps and the docs catalog were stale (17 Dec 2026). Status: FIXED (17 Dec 2026), with one known limit
- What: `python3 docs/sync_docs.py --check` was RED after wave 1 (2279 errors: layout 83, symbols 1004, references
  1018, API parity 172, environment variables 2, warnings 3), green after the wave-3 map writer (0 drift), and RED
  again after wave 4 (863 errors: layout 19, symbols 303, references 533, API parity 8) because wave 4 moved lines and
  added items. Cause: the lanes never edit `CODE_MAP.md` and `API_MAP.md` (one map writer, as designed).
- Fixed by the map writer after wave 4 (17 Dec 2026): every line number and every `(N lines)` heading was carried to
  the new source by a line diff against the wave-3 tree (checked by the tool, not trusted); the new code has rows
  (net.rs fallback, the link walk of `install.rs`, `cli/install.rs`, the controller and window test helpers, the
  three `tls_*_system_store.rs` tests and their sections); the layout lists the three new test files and the two new
  licence files; the prose of the changed behaviour was updated in both maps (certificate fallback, nested links,
  source saved by `--install`, local-mirror layout refusal, startup notes, the new dependencies, the 19 generator
  tests, `SSL_CERT_FILE` and `SSL_CERT_DIR`). `docs/catalog.js` was regenerated (3,263,667 bytes).
- Result (run after the last edit): `python3 -I -B docs/sync_docs.py --check` OK, 0 drift (83 catalog files, 2389 items,
  14 walkthroughs, 2061 references checked); `--self-test` OK. CODE_MAP.md 3421 lines, API_MAP.md 1071 lines.
- Known limit: the tool checks line numbers, names, signatures, flags, environment variables and config keys, not the
  wording. The roles of the older rows (about 900) were not re-read against the code, and the maps' wording about
  Windows behaviour is as the lanes recorded it (NOT RUN on Windows). Run the check again after any further source edit.

### F13. Flaky test: `connected_pushes_state_then_probes_and_the_probe_pushes_start_and_end` (17 Dec 2026). Status: FIXED (17 Dec 2026)
- What: failed 1 of 18 full runs during the audit, at `assert!(h.wakes.load(Ordering::SeqCst) >= 3)` in
  `crates/wslauncher/src/controller/tests.rs`.
- Why (traced): `emit()` in `controller/mod.rs` sends the event first and only then calls `wake`. The test reads the
  wake counter as soon as the third event arrives, so the counter can still be one behind. The race is in the test
  only; send-then-wake is the right order for the product.
- Fix: the test now waits, with a deadline, until the counter reaches 3 instead of reading it once (a comment at the
  assertion says why). The product code is unchanged, and the check is not weaker: it asserts the same thing, only
  the wait is new.
- Evidence: the integrator ran the test 20 times: 20 of 20 passed, and the wave-2 lane logs and the integration
  run record no failure of it in their full `cargo test --workspace` runs. Not proven by a failing-first run,
  because the race is rare.

### F14. Side effects and slips during the deep audit (17 Dec 2026). Status: fixed or contained
- One auditor ran `wine --version` once, which its brief forbade (no prefix made, no process left).
- Scratch copies that shared one cargo build folder ran each other's test binaries until two verifiers noticed and
  rebuilt in private folders. Prevention: every scratch copy builds into its own `CARGO_TARGET_DIR`.
- One auditor's scratch test deadlocked while holding the shared cargo lock for about 10 minutes; it was stopped by
  its exact PID. One agent wrote a file at the root of the shared scratch folder before making its own subfolder.
- 8 leftover test folders in the system temp folder (fake Proton, fallback starter, a web cache; about 170 KB,
  from test runs that were stopped early): removed.
- 3 small core dumps (about 70 KB each) from a deliberate crash demonstration are kept by systemd-coredump. Removing
  them needs root; this system's tmpfiles rule removes them after 3 days (`systemd-tmpfiles-clean.timer` is active).
- graphify queries rewrote `graphify-out/cache/last_query_stamp` inside the project (graphify's own cache, harmless).
  The graph misses some call edges (for example `build_state` and `play_checked` to `find_client_binary`), so
  callers were confirmed in the source.
- The audit's scratch files (1.1 GB) and two old Wine test prefixes (1.3 GB) in RAM-backed `/tmp` were deleted
  after the report was written.
- Prevention in the fix campaign (the audit's shared-target hazard): every cargo command went through one queue
  script (3 slots of `-j8`, one slot-taking mode for `build.sh`, offline, its own systemd scope, a 10 GiB memory
  floor) and every lane built in its own copy of the project with its own `target/` folder; nobody set
  `CARGO_TARGET_DIR`. The lane copy of `graphify-out` was not copied back into the project. The graph's missing call
  edges stay known (callers were confirmed in the source); a graph update is the campaign's last step, not part of
  this file.

### F15. The Linux program needed glibc 2.43, so it would not start on most distributions (audit, 17 Dec 2026). Status: FIXED, with known limits
- What: `objdump -T dist/WSLauncher` showed non-weak needs up to `GLIBC_2.43` (`acosf`, `atan2f`), because the build
  linked against this machine's glibc 2.44. Ubuntu 24.04 (2.39), Debian 12 (2.36) and older refused it before `main()`.
- Fix (owner's order): `build.sh` builds the Linux program with `cargo zigbuild` for
  `x86_64-unknown-linux-gnu.2.28` (`GLIBC_FLOOR`). Tools: `sudo pacman -S cargo-zigbuild`, installed by the owner on
  17 Dec 2026 (cargo-zigbuild 0.25.0, zig 0.17.1, clang22, lld22, llvm22-libs, compiler-rt22; the owner also picked
  the system `rust` package as pacman's cargo provider, unused by `build.sh` because `~/.cargo/bin` comes first). zig
  keeps its caches in `~/.cache/zig` and `~/.cache/cargo-zigbuild`, outside the project, rebuilt when missing and
  safe to delete (`~/.cache/zig` was 72 MB after the first builds and 258 MB after the reviews built extra glibc
  versions to test with).
- Three holes in my own gate, each found by an independent review and fixed (the real program was never affected):
  1. The first `check_glibc` skipped weak symbols, but a linker may record their glibc version without the weak
     flag (zig's link of this program does), and the loader then demands that version. The review built a program
     with only a weak `GLIBC_2.39` need: that check passed it, and a glibc 2.31 loader refused it. The gate's message
     also said "2.27" where the real program needs 2.28 (weak `statx`). Fix: read the loader's own version table
     (`objdump -p`, "Version References"; only entries flagged `0x02` are optional).
  2. The second version still ignored version names that are not numbered, such as `GLIBC_ABI_DT_RELR` (glibc
     2.36), and allowed `libgcc_s` without comparing its `GCC_x.y` versions. A second review linked a small program
     with RELR: the gate passed it and the glibc 2.31 loader refused it. Fix: every hard need must be a numbered
     `GLIBC_x.y` at or below the floor, and only glibc's own libraries are allowed (this program needs no
     `libgcc_s`).
  3. The third version read only the library list and the version table. A third review linked small programs with
     ld.lld that it passed but glibc 2.31 could not start: packed relocations without the `GLIBC_ABI_DT_RELR`
     marker (`--pack-dyn-relocs=relr`, or Android's packed format) crashed at start, and a symbol with no version
     at all (`--unresolved-symbols=ignore-all`) was not found. zig 0.17.1 refuses those flags, so the real build
     could not make such a program today. Fix: the gate also refuses packed relocations, filter libraries
     (`FILTER`, `AUXILIARY`) and dynamic tags objdump cannot name; a non-weak symbol without a version
     (`readelf --dyn-syms`); an interpreter other than `/lib64/ld-linux-x86-64.so.2`; and any version-table line
     in a form it cannot read (names with spaces or line breaks, lines out of place). It runs objdump and readelf
     in the C locale, so translated headings cannot hide the tables.
- Evidence (final build, `./build.sh` rc=0, "needs glibc 2.28 or newer and no other library"; program sha256
  f2533894..., the exact file every check below ran on): it printed "WS Launcher 1.0.0 (linux)" on glibc 2.31 (Steam
  Linux Runtime loader), 2.39 (local `ubuntu:24.04` image, no download) and 2.44, while the old program failed on 2.31
  and 2.39 with "GLIBC_2.43 not found". TLS against a local test server: identical to the old program (TLS 1.3 and
  1.2; key exchange ML-KEM-768+X25519, X25519, P-256, P-384; one TLS 1.3 and three TLS 1.2 cipher suites; 50 repeat
  runs, no crash). `--self-check` OK. No home, user, host or project path in the program; stripped; the embedded
  Windows starter byte-identical. Nothing written in the project outside `dist/`. `cargo test` 416 passed, clippy
  clean on both targets, maps 0 drift.
- Evidence for the final gate: 34 of 34 test cases pass (real programs and crafted objdump text). All 176 programs
  in the reviews' folders (166 test programs they built, plus 10 copies of the old and new launcher) went through
  it: the 100 it accepts all started on the glibc 2.31 loader, and the 8
  refused by the round-3 checks crash or fail there (the one with an odd interpreter starts only when the loader is
  run by hand). Real objdump names `FILTER` and `AUXILIARY` as the gate expects (two small test libraries). On
  this PC's 4,478 programs and libraries with a version table, the stricter reading found no line it cannot read
  and the same needs as the previous reading; nothing ever follows the table; and readelf and `objdump -T` listed
  the same non-weak symbols without a version in every file (4,059 files have some).
- Known limits: glibc 2.28 to 2.30 never ran here (no such runtime on this PC, nothing downloaded; 2.28 rests on the
  version table). A full TLS session with a trusted certificate was not exercised (UPDATE 17 Dec 2026: the program now
  trusts the system certificate store instead of built-in roots, see O15; still not exercised against a real server). The window was not opened on an older distribution. The gate refuses the known signs that a program
  would not start; it cannot prove that it will (a hand-made ELF could still fool it), and binutils older than this
  PC's 2.47 and translated tool output were not tried. If the gate stops a build, step 1 has already replaced
  `dist/WSLauncher.exe` while `dist/WSLauncher` stays old (as with any failed step before this change); rebuild
  before shipping. UPDATE 17 Dec 2026 (fix campaign): this limit is gone: `build.sh` now builds and checks in
  `target/dist-stage` and moves five files into `dist/` only at the very end, so a failed build leaves `dist/`
  untouched (the final `./build.sh` of the integration passed the gate: glibc 2.28 floor, resources, strings). `WS Setup.exe` changes on every build: two builds in a row differed in exactly 2 bytes, the PE
  build-time stamp and the PE checksum that covers it (checked 17 Dec 2026).

### F16. Flaky test `a_new_download_folder_survives_a_cleaner_running_at_the_same_time` (found 17 Dec 2026 by the campaign). Status: FIXED
- What: `platform::linux::proton::tests::a_new_download_folder_survives_a_cleaner_running_at_the_same_time` failed in the
  first full `cargo test --workspace` of wave 2 (6 of 48 runs under parallel load); a lane saw it fail once too.
- Why: two causes in `proton.rs`. (a) A real race: the cleaner could open the lock file of a finished download, take
  the freed lock after the same download had started again, and remove the NEW folder of the same name. (b) `WorkDir::create`
  gave up after 6 rounds of 40 ms. Not a test-only problem for (a).
- Fix: `judge_leftover` now checks that the lock file is still the same file (`still_the_lock_of`, new
  `Leftover::Changed`) before the cleaner or `WorkDir::create` removes anything; `create` waits 100 rounds of 10 ms.
  New regression test `a_lock_taken_on_an_old_folder_is_not_taken_for_the_new_folder_of_the_same_name`.
- Evidence: 0 failures in 224 stress runs of the test (8 x 7 parallel processes), then the full test run passed.

### F17. Breakage between the lanes found by the integrator (17 Dec 2026). Status: FIXED
- `cargo test --workspace`: one test pinned the old raw unsafe-path text (the audit requires the escaped form):
  updated, not weakened. `clippy` for `x86_64-pc-windows-gnu` failed 14 times (`serde_json` missing for the test
  build): added as a dev-dependency of `wslauncher`. A name clash (E0428) in a new function of the setup: renamed.
  The first Windows clippy run needed `WSLAUNCHER_SETUP_ALLOW_STALE_PAYLOAD=1` because `dist/WSLauncher.exe` was
  older than the sources (a designed check); after `build.sh` refreshed `dist/` it passed without it.
- Gaps wired by the integrator: `HttpMirrorSource` now forwards `layout_total_size` (web installs get the
  archive-length check); the `--install-desktop-entry` and `--remove-desktop-entry` commands save through
  `save_guarded` (a blocked settings file is never overwritten); `main.rs` of the setup no longer panics on a
  non-text argument (exit 2); `not_enough_free_space_is_refused` no longer passes silently when free space is unknown.
- Evidence (integrator, after the last edit): `cargo fmt --all --check` 0; `cargo test --workspace` 0 (392 + 260 + 1 + 6 +
  78 + 21 passed, 0 failed; 5 ignored by design); clippy `-D warnings` 0 on Linux and on `x86_64-pc-windows-gnu`;
  community tests 11 + 27 + 17 + 15 OK; `./build.sh` 0 with the glibc, resource and strings gates passed; `dist/data`
  metadata (inode, mtime) unchanged before and after.

### F18. Behaviour changes of the fix campaign the owner should know (17 Dec 2026). Status: information
- Install (window and `--install`) now refuses any non-empty folder (unless it carries the unfinished-install marker),
  the launcher's own data folder and folders around or inside it, the mirror and download folders, FAT/FAT32 folders and a
  FAT download folder, an unwritable folder, and a manifest over 256 GiB. `--cache-dir DIR` now keeps the download in
  `DIR/mirror-<id>`; an old `--cache-dir` folder that held the files directly is not reused (they are downloaded
  again). `--install` saves the folder and the source (CDN, `url:` address or mirror folder), and `--host` and `--lang` when given,
  after a verified install, loads (and so may rewrite) the settings file at the start like the window does, and runs a write test (it creates and
  removes folders and a test file) before the confirmation; with the global data folder it can create `data/` beside
  the program.
- Custom sources must be `https://` (http only for this computer). On Linux the system CA bundle is trusted, or the roots built
  into the program when the system holds no readable CA certificate (one `NOTE:` line on stderr; full verification
  stays on); on Windows the Windows store and system proxy are used (O13, O15). `WSLauncher.exe` needs Windows 10 or later.
- Exit on Linux no longer runs `wineserver -k`; it ends only the games this window started (marker
  `WSLAUNCHER_START`). This replaces the mechanism of the owner's ruling of 16 Dec 2026 in F6 (`wineserver -k` and
  the process group) with a marker; the intent, closing only the game this launcher started, is unchanged; Proton's files move to the per-user folder when the data folder's drive refuses symbolic
  links; an automatic GE-Proton download that failed is not repeated in the same run.
- The 16.7 GB wording is now 17.7 GB, the local-install figure is worked out from the mirror's layouts, and the free
  space needed on one drive for a web install is stated as about 37 GB (19.3 GB plus 17.7 GB).
- Install also refuses links anywhere below the game's folders and a local mirror folder missing a required layout (wave 4).
  A replaced server address is said at start (window toast; `NOTE:` on stderr for `--install` and the Linux
  desktop-entry commands).
- The Windows setup now installs `LICENSE` and `THIRD-PARTY-NOTICES.txt` beside the launcher, `uninstall.exe` with
  no arguments uninstalls, and the uninstaller removes `WSLauncher.exe` first.

### F19. A search over `launcher-rs` printed three folder names inside `dist/data` (17 Dec 2026). Status: contained (nothing read or changed)
- What: at the end of the map writer's work (wave 3) one agent ran `find . -name __pycache__` in `launcher-rs`
  without leaving `dist` out. It printed three folder NAMES under `dist/data/protons`. No file was opened or read,
  nothing was changed (the folder's inode and modification time were checked before and after the later builds).
- Why: no prune of `dist` in a recursive `find`. The owner's data in `dist/data` must never be listed.
- Fix: every worker prompt from wave 4 on carries the rule: never run `find`, `grep -r`, `rg`, `du`, `ls -R`, `tree` or
  any other recursive walk over `launcher-rs` without pruning `dist` (for example
  `find . -path ./dist -prune -o -name x -print`). Wave 4 had no such slip: the integrator's checks show
  `dist/data` metadata (inode 60144931, modification time 1797486604) unchanged before and after `build.sh`.
- Also (wave 4, harmless): the code lane ran `cargo fmt --all` once directly instead of through the queue; it only
  formats, builds nothing and touches no target folder.

### F20. Tests left temporary folders in `/tmp` (found in wave 4). Status: FIXED (17 Dec 2026), old folders removed
- What: a full `cargo test --workspace` left 3 folders per run (5 of 405 tests, run alone, left something): a
  `/tmp/.tmpXXXX` holding only `data` or `fallback`, or a stand-in Proton folder (`GE-Proton-Fake`, `cache`).
- Why (root cause): the controller tests' harness `H` (`crates/wslauncher/src/controller/tests.rs`) ended while the
  controller's threads were still running. The harness folders were removed, and a thread that saved a setting or
  created a folder afterwards brought the folder back (or made the removal fail half way). Two listing tests that
  block a stand-in on purpose left their stand-in Proton folder because the process ended while a detached thread
  still held it.
- Fix: `impl Drop for H` releases the stand-ins held on purpose, sends Close, waits (at most 10 s) until all
  controller threads have ended, then waits until no other thread holds the Proton stand-in. A failed wait leaves the
  folder and does not fail a test. New test `controller_tests_leave_no_temporary_folder_behind` re-runs the five
  formerly leaking tests three times, each in a child process with its own empty `TMPDIR`, and requires that folder
  to be empty; with the fix disabled it fails 3 of 3 times.
- Evidence: the integrator's full `cargo test --workspace` left no new `/tmp/.tmp*` folder (57 before, 57 after, the
  same names). The 57 older folders were NOT deleted by this round (their contents match the leak patterns:
  data, fallback, cache, GE-Proton-Fake); removal is the overseer's job after checking them.
- Removed (17 Dec 2026, overseer): all 57 old `/tmp/.tmp*` folders, after checking each one: owned by this account,
  dated 16 Dec 23:28 to 17 Dec 12:28 (before the fix), top level only `data`, `fallback`, `cache` or
  `GE-Proton-Fake`, 108 synthetic test files (55 KB) in all, none open by any process. One folder had been left
  read-only by a test, so its write permission was restored before removal. Afterwards: 0 left. A fresh full
  `cargo test --workspace` made 0 new ones.

### O21. Flaky controller test, cause never found (found in wave 4). Status: CLOSED 18 Dec 2026 as probably fixed by F20; reopen if it fails again
- What: `controller::tests::a_custom_source_is_named_by_its_host_and_a_declined_confirm_downloads_no_pack` failed
  once in about 33 runs of the `wslauncher` tests in the code lane: the stand-in server logged `manifest.json` twice,
  one request expected (left: `["manifest.json", "manifest.json"]`).
- Not reproduced: 150 runs of the test alone, 25 runs of the whole `wslauncher` test binary, the lane's final full run,
  and the integrator's full run (788 passed, 0 failed). The code and what the test checks are unchanged; the
  assertion message now prints the whole request log, so the next failure shows where the second request came from.
- Guess, NOT verified: a stale client of an earlier test hitting a reused port. Next step: if it fails again, read the
  printed log, and give each test's stand-in server its own port range or a request counter that ignores strangers.
- Overseer's check (17 Dec 2026): in this test only one `manifest.json` request can come from the code under test.
  Install opens one `HttpMirrorSource`, which fetches the list once (behind a lock); ureq does not resend a request on
  a fresh connection; the CDN check goes to the dead port 1 here and is not started for a custom source. So the
  second request came from another test's client reaching this test's port. A reused port is possible but too rare by
  chance alone to explain 1 in 33, and the one failure happened in the lane's third run while its harness and TLS
  changes were still being written, so unfinished code is also possible. Stress run after wave 4: 76 runs of the
  whole `wslauncher` test program (3 at a time, 8 test threads each, private TMPDIRs): 0 failures, 0 leftover
  folders. It was stopped at 76 of 102 because it held 24 cores while the owner was using the PC (exit 143 = stopped,
  not a test failure). Still OPEN: cause unknown. The printed log will tell: the CDN check sends `Cache-Control: no-cache`.
- Overseer's analysis (17 Dec 2026, later): the one failure came in the lane's third full run, before the harness fix
  that makes every controller test end cleanly (F20). Until then up to three controller threads per run outlived
  their tests, so a request from another test's controller (its CDN check or an install) reaching this test's
  stand-in is the most plausible source; the printed log will tell them apart (the CDN check sends
  `Cache-Control: no-cache`, the install does not). After F20 there were more than 300 runs of the whole test
  program or of this test alone, in the lanes, the review, the integration and my own, with no failure. So: probably
  fixed by F20, NOT proven. 
- Soak (18 Dec 2026, overseer): the whole `wslauncher` test program, 202 runs in 40 minutes, two at a time, at idle
  CPU priority, each run with its own temporary folder. The flaky test did not fail once. One run failed, and not
  because of it: `controller_tests_leave_no_temporary_folder_behind` could not start its child process ("No such
  file") because my own rebuild replaced the test program's file while that run was going (its log is kept in
  `.audit-fix/real-runs/soak-invalid-run-w2-r5.log`); the 193 runs on the final test program all passed, and no
  run left a temporary folder behind. With the lane, review, integration and final-check runs that makes more than
  500 runs since F20 without this failure.
- Decision: closed as probably fixed by F20. The cause was never seen, so this is not proof: if the test fails again
  its assertion now prints the whole request log (the CDN check sends `Cache-Control: no-cache`, the install does
  not), and the entry is reopened with that log.

### F21. The campaign's tests made the Star Code privacy gate stop (found 17 Dec 2026 by the overseer). Status: FIXED (17 Dec 2026), verified
- What: `starcode.py privacy gate` over the source tree (a copy without `dist`, `target` and `graphify-out`) said
  blocked-incident with 23 "confirmed" local paths. All 23 were made-up example paths that the campaign had added
  to unit tests and one code comment (home folders named `me`, `someone`, `p` and `acct` under the Linux home
  root, and a Windows user folder named `x`) in
  `client.rs`, `portable.rs`, `desktop_entry.rs`, `play.rs` and `wslauncher-setup/src/plan.rs`. None held the real
  account name, home folder or computer name (checked one by one). The tree before the campaign had 0 such paths.
- Why (root cause): the gate's local-path rule flags every `/home/<name>` and `C:\Users\<name>` path, made-up or
  not, and the campaign's final check counted only the real home path and account name, not the gate's own rule.
- Fix: the same tests now use made-up paths the rule does not match and that keep each test's meaning: a `/data`
  btrfs mount in place of `/home` in the mount-pool fixture, `/homes/<name>` homes, and
  `D:\Profiles\x\AppData\...` for the setup tests (the uninstaller is recognised by its file name only). The
  comment in `play.rs` now says "a home `me` is not `me2`". 26 lines changed, no line added or removed, so the
  maps keep their line numbers; `docs/catalog.js` was regenerated because it quotes the test code.
- Evidence: gate re-run: 0 confirmed. It holds for review on 6 suspected addresses, all licence text that must stay
  word for word: the Free Software Foundation's postal address (LGPL/GPL texts in `licenses/LGPL-2.1.txt` and
  `THIRD-PARTY-NOTICES.txt`) and one copyright line, "Jasper St. Pierre", read as a street. `docs/catalog.js` is
  over the gate's 1 MiB file limit, so it was checked on its own with `--text-file`: allowed, 0 confirmed,
  0 suspected. `community/`: allowed. Images and fonts are skipped by the gate (binary, unchanged by the campaign).
- Lesson: a final check runs the real gate, not a stand-in count.
- Checked after the edit: `cargo fmt --all --check` clean, gate 0 confirmed, `sync_docs.py --check` 0 drift.
  Re-check run at low priority (nice 19, after the shared heavy-job lock, `.audit-fix/final-recheck.sh`): the three
  crates were recompiled; `cargo test --workspace` 788 passed, 0 failed, 5 ignored; clippy `-D warnings` clean on
  Linux and on `x86_64-pc-windows-gnu`; `./build.sh` passed its glibc 2.28, resource and privacy checks; the five
  `dist` files (both launchers, `WS Setup.exe`, the notices, `LICENSE`) are byte-identical to before the edit, as a
  test-only change should be; `gen_notices.py --check` up to date (221 crates); `dist/data` unchanged; the tests left
  0 folders in their private TMPDIR.

### F22. Real runs after the fix campaign, and a wording fix they led to (17 Dec 2026, overseer). Status: done; limits below
Three things the campaign had only compiled or simulated were run for real on this PC. All in scratch folders; the
owner's `~/.wine`, home folder and `dist/data` were not used (`dist/data` ID and time unchanged).
- Real HTTPS (the shipped `dist/WSLauncher`, copied to scratch; a stand-in mirror behind a `socat` TLS server on
  127.0.0.1 with a throwaway test CA whose keys were discarded; `SSL_CERT_FILE` and `SSL_CERT_DIR` chose the system
  store; `--install <dir> --source url:https://127.0.0.1:PORT/ --yes`):
  1. store holds the test CA: handshake and manifest read OK (the run then stopped on "The mirror's manifest is
     missing blocks.pack", the fault of my tiny mirror; nothing was downloaded);
  2. store holds another CA: refused, `UnknownIssuer`, exit 1;
  3. empty store: the one `NOTE:` line, built-in roots, refused with `UnknownIssuer` (the fallback still verifies);
  4. host name `localhost` with a certificate for the IP only: refused, "certificate not valid for name".
  Not covered: the real CDN, the Windows certificate store and proxy, expiry, a longer chain.
- Finding from it: the refusal read `io: invalid peer certificate: UnknownIssuer.` (rustls' own words). Fixed:
  `net::plain_request_text` (used by `request_text` in `mirror/http.rs`) now says it in plain English (unknown
  authority, wrong name, run out, not valid yet, withdrawn, anything else) and keeps rustls' text at the end as
  `(Technical detail: ...)`; control characters are dropped and the detail is cut at 300 characters. Four new tests; a
  mutation (the unknown-authority rule broken) failed one. README and the site's troubleshooting entry say what to
  check. Not yet seen on Windows, where the platform verifier words some failures differently (they get the general
  sentence and the technical detail).
- Wine 11.23 (system Wine; throwaway prefix with its own HOME and XDG folders, no display, menu builder, Mono and
  Gecko switched off): `WSLauncher.exe --version` and `--self-check` ran, also with redirected output; `WS Setup.exe
  /S` installed `WSLauncher.exe`, `uninstall.exe`, `LICENSE` and `THIRD-PARTY-NOTICES.txt` under
  `%LOCALAPPDATA%\Programs\WS Launcher`, a Desktop and a Start Menu shortcut, and the uninstall entry in HKCU
  (name, version, location, both uninstall strings); a second `/S` over it exited 0; `uninstall.exe /S` exited 0 and
  12 s later the folder (self-delete through `cmd` and `ping`), both shortcuts and the entry were gone. Wine is not
  Windows: see O12 for what this does and does not settle. The marker result is in O14.
- Clean-room rebuild: the source (no `dist`, `target` or `graphify-out`) copied to another folder
  (`.audit-fix/cleanroom/launcher-rs`) and built from scratch with `./build.sh` (243 crates compiled, no compiler
  cache): every gate passed and `WSLauncher`, `WSLauncher.exe`, `WS Setup.exe`, `THIRD-PARTY-NOTICES.txt` and
  `LICENSE` were byte-identical (SHA-256) to the shipped `dist`. So cli-build-17 holds for this machine and
  toolchain, independent of the folder. Repeated after the wording fix above (which changes the programs): again 243
  crates from scratch, again all five files byte-identical to the new shipped `dist` (`WSLauncher` 82be92d1...,
  `WSLauncher.exe` bebed752..., `WS Setup.exe` 19965c55...). Other machines and other toolchain versions were not tried. A third rebuild after the command-line
  cache change (F23): again 243 crates from scratch and again byte-identical to the final shipped programs
  (`WSLauncher` c5658a38..., `WSLauncher.exe` 59f16b5d..., `WS Setup.exe` c13df2eb...).
- Real window (the shipped `dist/WSLauncher --ui-demo`, copied to scratch, on DP-3). First try: Spectacle captures
  only; the click-through was blocked because KDE asked "python3 is asking to control input devices", a security
  permission that I did not approve (I closed the prompt, which is a Deny). Later the owner granted the desktop
  control tool himself, and the click-through ran with it (screenshots, clicks, paste), once as an X11 window through
  Xwayland and once as a native Wayland window (placed on DP-3 with a throwaway KWin script):
  - The frame is 1024 x 686 plus a 22 px transparent shadow margin (which first looked like a stray strip).
  - The cog menu lists Game Directory, Source, Install a client, Language, Server, Proton, Look, App menu and
    About / Licences.
  - About / Licences opens a scrolling panel: "WS Launcher is free software. Copyright (C) 2026 the WS Launcher
    authors", the no-warranty sentence, AGPL-3.0-only, and "the licence text is the file LICENSE, and the notices for
    the fonts and other parts it uses are in THIRD-PARTY-NOTICES.txt. Both sit beside the program."
  - Source shows the WS Launcher CDN (with its live badge in the demo), Custom (address field), Local mirror, "Choose
    mirror folder..." and "Clear download cache...". The button answered "There is no downloaded game data to remove."
    on both paths (the demo has no cache).
  - Paste into the Custom address field worked on the X11 path and on the native Wayland path (the tool's paste mode;
    the clipboard was empty before and was put back); the Custom option selects itself when its field is used.
  - Pasted Japanese, Korean, Thai, Arabic, Hebrew and Devanagari words all drew as real glyphs, not empty boxes
    (small captures, read by eye).
  Not exercised: the short-screen fit (it needs a monitor shorter than the window; I did not change your display
  modes), the keyboard-zoom-off and the Register second-click guard (the demo has no browser), and the real controller's
  confirm dialog with real caches (that is covered by tests and by the command-line run in F23). No keystroke was sent
  to any other window, the demo and the scratch copy were closed and deleted, and the captures were not kept.
- Slip, no harm: my first restore after a mutation test kept the old file time, so cargo reused the broken build and
  the test seemed to fail after the restore. The file was byte-identical; after `touch` the tests passed (8 of 8).
  Lesson: after restoring a file, touch it before the confirming run.

### F23. Command-line cache cleaning, the CLI half of audit failure-paths-10 (18 Dec 2026). Status: FIXED, run with the shipped program
- What: `WSLauncher --clear-download-cache [--yes] [--cache-dir DIR]`. Without `--yes` it lists the `mirror-*` download
  folders of the cache root (`<data folder>/cache`, or DIR, the same meaning as for `--install`) with their sizes and
  removes nothing; with `--yes` it removes them through the same `cache::clear` as the window, which leaves a folder
  alone while another launcher holds its `download.lock`. Exit 0 (also when there is nothing to remove), 1 a folder
  could not be removed (the others are still tried), 2 a bad option (usage).
- Safety: only `mirror-*` folders directly inside the root are touched; a link named like one is not followed and a
  file or other folder stays, so a wrong `--cache-dir` cannot remove anything else.
- Code: new `cli/cache.rs`; `list_in` in `controller/cache.rs` (the window's `list` calls it); `cache` made reachable
  from the command line; the mode wired into `cli.rs`. Seven new tests (six in `cli/cache.rs`, one parse test in
  `cli.rs`). A mutation (the `--yes` gate removed) failed one test; the file was restored with a fresh time.
- Run with the shipped program (scratch folder, sparse files): list showed 1.6 GB and under 0.1 GB, removed nothing,
  exit 0; `--yes` removed both ("Removed 2 download folders and freed 1.6 GB"), exit 0; again: "There are no
  download folders to remove", exit 0; `--cache-dir` list and `--yes` touched only its own `mirror-*` folder (a
  neighbour folder and its file survived); `--bogus`: usage, exit 2.
- Docs: README, the site's command table, the API map (mode row, options table, exit codes), the code map (new
  section, layout row, rows) and the catalog. The change shifted 144 line numbers in the maps; a diff-based tool
  (`.audit-fix/real-runs/remap.py`) moved them and the checker is at 0 drift (84 files, 2416 items, 2068 references).
- Full re-check: 799 passed, 0 failed, 5 ignored; fmt, clippy on both targets, `./build.sh` gates, notices and docs
  checks all passed; `dist/data` unchanged. Final programs: `WSLauncher` c5658a38..., `WSLauncher.exe` 59f16b5d...,
  `WS Setup.exe` c13df2eb... (a third clean-room rebuild matched them byte for byte, see F22).
- Limits: not run on Windows; the exit-1 path is a unit test and is skipped (loudly) when the tests run as root.

### F24. First real install and first real Play, with a leftover Wine process found and fixed (18 Dec 2026). Status: FIXED, verified with the real game
The owner allowed O1, O2 and O3 to be tested for real, into an empty test folder on the Games drive (btrfs, 3.4 TB
free), with the desktop control tool. The shipped `dist/WSLauncher` was run in place on its own data folder at lower CPU
priority and its window was placed on DP-3 with a throwaway KWin script.
- O3, the folder dialog: pressing Install showed "Checking the download source..." (the real CDN's file list, over real
  HTTPS with the system trust store), then the system folder dialog opened (KDE's portal dialog): "Choose the folder to
  install into. An empty folder is expected." The test folder was chosen with Open. The confirm text read: "Install
  WildStar into: <folder> Downloads 17.6 GB of the 17.7 GB game data from the WS Launcher CDN, checks it, then builds the
  client (about 17.7 GB, with English, German and French). The download resumes if it is interrupted."
- O2, the install: the download ran at about 246 MB/s (11.1 GB in 45 s); the whole install, download plus building the
  client, took about 1 min 50 s and ended with "Install complete." and "Ready to play, ver.16042 100%". The folder holds
  Bootstrap, Client, Client64, Launcher, Patch and Wildstar.exe, 17,697,776,612 bytes; the archives are ClientData 13.1 GB,
  ClientDataDE 1.58 GB, ClientDataEN 1.36 GB and ClientDataFR 1.50 GB; `WildStar64.exe` is 13.9 MB; no incomplete marker
  is left. The downloaded pack was removed from the cache afterwards (30 MB of small files are left). After a restart the
  launcher still showed "Ready to play", so the saved folder persists.
- O1, Play: PLAY ran `proton run` of GE-Proton11-19 with the embedded starter, `WSLauncher Starter.exe --launch
  <folder>\Client64\WildStar64.exe /auth bezgelor.com /authNc bezgelor.com /lang en /patcher bezgelor.com /SettingsKey
  WildStar /realmDataCenterId 9`, exactly as designed. The game opened full screen on DP-3, played its intro and reached
  its login screen (email, password, Log In, Credits, EULA, Configure, Exit); no login was tried. All 15 processes of the
  run (the Proton script, steam.exe, the Wine server, services, two winedevice, plugplay, svchost, lsass, explorer,
  rpcss, tabtip, xalia, the starter and the game) carried `WSLAUNCHER_START`.
- The bug: closing the launcher ended 14 of the 15 within a second, but one `winedevice.exe` stayed alive after the
  launcher had gone (idle in a kernel wait, 13 threads). It had caught SIGTERM and did not exit: with the Wine server
  already gone, nothing makes an idle Wine helper leave. Exit sent SIGTERM once and never checked. Repeated Plays would
  pile such processes up (the orphaned Wine processes found at the start of this project look like the same thing).
- The fix (`platform/linux/play.rs`): `stop_list_within` sends SIGTERM, then every 50 ms looks again at which pids still
  carry the marker, and after `STOP_GRACE` (5 s) sends SIGKILL to those (the marker is read again just before, so a
  reused pid is never hit); when everything ends at once nothing waits. Two new tests: a stand-in that ignores SIGTERM
  (`trap '' TERM`) is gone after the grace period, and an obeying one does not make Exit wait. A mutation (the kill
  turned into a no-op) failed the first. README and the site's Exit paragraph say what was tested.
- Verified with the real game: a second real Play (the new build), login screen, launcher closed: at +1 s only
  `winedevice.exe` was left, the launcher waited its grace period, killed it and left at +5 s; 0 marker processes and
  0 Wine processes remained. That was a second game launch, made only to check this fix.
- Also: 801 tests passed, 0 failed, 5 ignored; fmt, clippy on both targets, `./build.sh` gates, notices and docs
  checks all passed. Only the Linux program changed (`WSLauncher` e5d6e1a3...); `WSLauncher.exe` and `WS Setup.exe`
  came out byte-identical to before.
- Left as it is: the launcher's saved game folder is now the test folder, and the installed game (17.7 GB) is still
  there. Not covered: logging in (no account), gameplay and performance, the Windows direct Play path, other Proton
  versions, a Wine server that was already running, the portal dialog staying after exit (O17).
