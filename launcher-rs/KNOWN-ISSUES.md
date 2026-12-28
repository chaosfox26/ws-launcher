# Known issues (WS Launcher 0.1)

The short list. The full development log, with evidence for every entry, is [notes/FAILURES.md](notes/FAILURES.md).

## Not tested on real Windows yet

The Windows launcher and installer were built and tested under Wine, not on a real Windows PC. Expect rough
edges there first:

- The installer is not code-signed, so Windows shows "Windows protected your PC" (More info, then Run anyway).
- Not seen on real Windows: the rounded window corners, display scaling above 100%, starting the launcher from a
  mapped network drive, replacing the program while it is running, and Play itself.
- The Windows certificate store and system proxy are used for downloads; this path has not been run on Windows.

## Linux

- Tested for real on one system: a full install from the CDN and Play through GE-Proton. Other Proton versions
  and systems with glibc 2.28 to 2.30 are untested.
- Steam installed as a Flatpak or Snap, and extra Steam libraries, are not searched for Proton.
- If you close the launcher while the system folder dialog is open, the dialog can stay on screen.
- FAT and FAT32 drives cannot hold the game (4 GB file limit). Real FAT, exFAT and NTFS drives were only
  simulated in tests.

## macOS

- There is no download yet: build it yourself (see [README.md](README.md#macos)). It is not a signed `.app`.
- Tested on one Apple Silicon Mac. The Intel build has not run on a real Intel Mac.
- Two launcher windows that use the same `data` folder share one Wine: closing one also closes a game started from
  the other.

## All systems

- On a screen shorter than the window, the content scales down to fit. This was tested in code, not seen on such
  a screen.
- No screen-reader support, and keyboard-only use is limited.
- The command line can clear download caches (`--clear-download-cache`), but an install that was cancelled keeps
  its partial download until you clear it or install again.

Found something else? Please open an issue: https://github.com/chaosfox26/ws-launcher/issues
