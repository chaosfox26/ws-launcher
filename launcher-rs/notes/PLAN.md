# WS Launcher (first called Nexus Unleashed launcher), Rust edition: the original build plan (historical)

Written 16 Dec 2026 (owner's request: "build the full rust launcher ... identifies between windows and
Linux ... use proton on Linux and no proton on Windows"). This folder holds the new launcher. The C#
launcher in `../launcher-linux/` stays untouched as the reference and fallback until the Rust one
passes every check below.

## Goal

One Rust code base that builds:
- **Linux:** `NexusUnleashed`, one file, native window. It plays through **Proton**: it finds,
  downloads and picks GE-Proton, and starts the game through it.
- **Windows:** `NexusUnleashed.exe`, one file, native window, **no Proton anywhere**. Play starts
  `WildStar64.exe` directly.

Same look, same behavior, same `config.json`, and it must produce the same install, byte for byte.
No web view, no .NET, nothing for the player to install.

## Platform rules

- The platform is chosen at **build time** (`cfg(target_os)`); the Windows build contains no Proton
  code or menu, and the Linux build contains no Win32 process code.
- The **Windows build under Wine** (a player running the .exe through Wine or Proton by hand) still
  behaves as Windows: direct start, no Proton. It notes "running under Wine" in its log, nothing more.
- On Linux, Proton still needs a small Windows program to start the game: the client's command line
  must begin with `/auth`, which needs `CreateProcessW`. The Rust **Windows build** fills that role
  through its `--launch` mode, so the Linux build carries its own Windows twin (replacing today's C#
  `NexusUnleashed Launcher.exe`).

## Must match today's launcher (the parity list)

The C# sources in `../launcher-linux/src/Tools/` are the specification. SPEC.md (written first, from
those sources) records every behavior with file and line references. In short:

1. **Settings:** the same `data/config.json` beside the binary (with the same fallback when that folder
   is not writable) and the same field names, so existing users keep their settings. Language is only
   en/de/fr (anything else becomes en). Default server is bezgelor.com. Source is cdn/custom/mirror.
2. **Installer:** CDN download (manifest.json, resume with Range requests, retries, SHA-256 per file,
   `.sha256` markers, cache at `data/cache/mirror-<first 12 hex of sha256(url)>`, the pack deleted after a
   good install); local-mirror install; archives assembled from `.layout` files; loose modules written
   from blocks, **with each file's timestamp set to its index WriteTime** (the client rejects anything
   else). The free-space check (18 GiB for a web install, 15 GiB local), the confirmation text, and
   refusing a folder that already holds a client.
3. **Play:** the arguments `/auth <host> /authNc <host> /lang <xx> /patcher <host> /SettingsKey WildStar
   /realmDataCenterId 9`, started in `Client64`. Linux: through Proton (the same environment variables
   and prefix as today). Windows: CreateProcessW directly. The game quits when the launcher's Exit is
   clicked.
4. **Live CDN status:** a fetch of manifest.json shows LIVE · ms / checking / offline with a reason;
   the CDN is shown as the glowing "Nexus Unleashed" tag; its raw address never reaches the screen.
5. **Menus:** Game Directory, Source (CDN / Custom / Local mirror), Install a client, Language,
   Server, Proton (Linux only), Look (Nexus / Bezgelor), App menu (Linux only).
6. **Look:** the same banner, logos, progress bar, the Install / Cancel / Play button, the gear menu,
   dialogs and toasts, drawn natively (assets reused from `web/`).

## Added for testing

A headless command line, so installs can be checked without the window:
`NexusUnleashed --install <dir> --source cdn|mirror:<folder>|url:<https url> --yes`
(prints progress, exit code 0 only on a verified install).

## Checks (nothing is "done" without these)

1. **Byte-identical install:** a headless install from the local mirror (read-only:
   `restored/realm-portable` is frozen) into a scratch folder gives the same 103 files, SHA-256 and
   timestamps, as the verified CDN install of 16 Dec 2026 (the fingerprint is kept in `tests/`).
2. **CDN path:** the download logic, tested against a local stand-in server that supports Range
   requests and drops the connection once (resume proven). Then one real CDN install, which the
   overseer runs with the owner's OK.
3. **Settings compatibility:** today's `config.json` loads unchanged; a missing or corrupt one gives
   the defaults.
4. **Windows build:** builds from Linux; `--launch` under Proton starts the client with `/auth` first
   (one game launch, owner's OK, run by the overseer, not a worker).
5. **Window:** opens on DP-3, menus fit the window, the live pill works, no address is shown.
6. Unit tests for the index/archive reader, the layout assembler, the manifest checks and the path
   safety rules; `cargo clippy` clean; `cargo test` passing.

## Not in this round

macOS (the code stays portable; Mac needs a Mac to build and test). Changing the CDN or the C# launcher.
