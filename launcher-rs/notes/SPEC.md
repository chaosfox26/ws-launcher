# Nexus Unleashed launcher: behaviour specification

> **Renamed 17 Dec 2026 (owner):** the launcher is now **WS Launcher** (binaries `WSLauncher`, `WSLauncher.exe`, installer `WS Setup.exe`, crates `wslauncher-core`, `wslauncher`, `wslauncher-setup`, app id `wslauncher`, env prefix `WSLAUNCHER_`). This spec, `spec/`, `PLAN.md` and `FAILURES.md` keep the original Nexus Unleashed names as written at the time.

## Intentional differences from the historical spec

- Cancel is checked between layout records.
- A layout tag other than 0, 1, 2 is an error.
- A failed time set is an error.
- The final check also compares modification times.
- `NU_LOG` is now `WSLAUNCHER_LOG`, and the User-Agent is `WSLauncher/1.0`.
- Proton is unpacked in pure Rust.
- A stalled download ends after 60 seconds without data.
- Exit closes the games it started (owner ruling 16 Dec 2026).
- `--launch` with one argument prints the usage.
- The desktop-entry flags exit 1 on failure.
- A local mirror with `blocks.pack` but no `blocks.idx` is reported as not ready.
- The old `nexus-unleashed.desktop` menu entry is removed on every start; `--remove-desktop-entry` also removes the old `nexus-unleashed` icons.

`spec/` keeps the old product name (Nexus Unleashed) as a historical record.


Written 16 Dec 2026 from the C# launcher sources (`../launcher-linux/src/Tools`, read-only reference), every statement
with a `file:line` reference. The specification is split in three parts, kept in `spec/`:

| Part | File | Covers |
|---|---|---|
| A | [spec/SPEC-A-core.md](spec/SPEC-A-core.md) | config.json schema and rules, normalizers, Portable data folder, ClientLocator, `--launch`, the install algorithm (manifest, path safety, resume, retries, `.sha256` markers, cache id, DeletePack, free-space rule, texts), local mirror formats (`blocks.idx`, `blocks.pack`, NXLY layouts, pointer files), InstallService (roots, modules, mtimes), the `.index` / `KCAP` reader, test vectors from real data |
| B | [spec/SPEC-B-platform.md](spec/SPEC-B-platform.md) | Play (arguments, Windows `CreateProcessW`, the `--launch` helper, Linux Proton invocation and environment), state machine and texts, live CDN probe, source modes, language, server, Look, Proton manager, desktop entry, window behaviour, the UI/backend command and state contract |
| C | [spec/SPEC-C-ui.md](spec/SPEC-C-ui.md) | The look: window geometry, palette, fonts, every element, the gear menu, dialogs, toasts, glowing tag and LIVE pill, per-state UI, assets |

## Where the Rust code deviates from the C# (all deliberate, all tested)

| Topic | C# | Rust | Why |
|---|---|---|---|
| Failed mtime | swallowed | fails the install | the client rejects wrong mtimes (A F2) |
| Corrupt `config.json` | overwritten, no backup | renamed to `config.json.bad`, then defaults | never lose a file silently (A F3) |
| Missing DE/FR layout or `Wildstar.exe` | silent | install continues but says so loudly (warning in the result; the headless check exits 1) | FAIL LOUDLY (A F1, F5) |
| Retry counter | never reset per file (12 retries per file) | reset whenever a retry made progress | a flaky link cannot exhaust it on the 17.6 GB pack (A F9) |
| Manifest path regex | accepts a trailing newline | strict | bug, not a requirement (A F6) |
| Zero-size manifest file | crash | empty file + marker | (A F6) |
| `SameDrive` | always false on Linux | compares `st_dev` / volume | the space check was wrong (B 0.3) |
| `HideCdnHost` | applied in 3 places | applied at one central point to every outgoing string | the CDN address must never reach the screen (B 0.4) |
| Proton unpack | `tar` child process | pure Rust (flate2 + tar), traversal-safe | no external tool; cancel works |
| Read stalls | could hang forever | 60 s stall timeout, retried | (A 8.5) |
| "Game quits when Exit is clicked" (PLAN.md) | not in the C#: only the `--launch` helper ends a client whose windows have been gone for 5 s | Exit closes the games this launcher started (owner ruling 16 Dec 2026) | owner ruling 16 Dec 2026 (B 0.1) |
| Windows build | older, local-mirror-only UI | the Linux flow (CDN, custom URL, local mirror, probe), without Proton / App menu | PLAN.md: one behaviour |
