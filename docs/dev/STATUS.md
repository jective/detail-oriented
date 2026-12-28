# Test record, 0.1.0

What was actually run for this release, and where. The earlier record is
[status-2026-09.md](status-2026-09.md).

| Check                                                                 | Windows 11 x64        | Ubuntu 24.04 x86-64 (WSL 2)  | macOS 15.7, Apple Silicon        |
| --------------------------------------------------------------------- | --------------------- | ---------------------------- | -------------------------------- |
| Rust test suite                                                       | 1,249 passed          | 1,249 passed                 | 1,250 passed                     |
| Interface tests (Vitest)                                              | 162 passed            | not run                      | not run                          |
| Package built                                                         | `.msi`, `.exe` (NSIS) | `.deb`                       | `.dmg`                           |
| Packaged app finds its 16 engines with a minimal `PATH`               | passed (from the MSI) | passed                       | passed                           |
| Packaged app writes 13 formats, reads JPEG 2000, CMYK TIFF, PSD, HEIC | passed (from the MSI) | passed                       | passed                           |
| Import, preview and export by hand in the packaged app's window       | not run               | passed, on a virtual display | launch only; not clicked through |

The Windows and Linux packages above were unpacked, not installed; the Mac app was copied out of the `.dmg`. CI installs, exercises and
uninstalls the NSIS package on Windows Server.

Not tested: Windows 10, ARM Windows, Intel Macs (no build exists), macOS versions other than 15.7, any
Linux distribution other than Ubuntu 24.04, and a physical Linux desktop.
