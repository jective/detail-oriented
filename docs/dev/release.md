# Release

| Platform     | Installer             | Minimum                                                     | Built on             |
| ------------ | --------------------- | ----------------------------------------------------------- | -------------------- |
| Windows x64  | `.exe` (NSIS), `.msi` | Windows 10 1809, the oldest WebView2 supports; WebView2 110 | Windows 11, or CI    |
| macOS arm64  | `.dmg`                | macOS 12, set as the deployment target of every library     | macOS, Apple Silicon |
| Linux x86-64 | `.deb`                | glibc and WebKitGTK 4.1 as new as Ubuntu 24.04's            | Ubuntu 24.04         |

The minimum versions are build settings; [STATUS.md](STATUS.md) lists the systems actually tested.

There is no AppImage: it would redistribute about a hundred of the build machine's libraries, whose
source would then have to be published too.

## Steps

1. Set the version in `Cargo.toml`, `package.json` and `src-tauri/tauri.conf.json`.
2. Run the checks in [building.md](building.md) and commit. Everything below must come from that one
   commit, because the source archive is taken from it.
3. Build and check the installers on each platform as described in [building.md](building.md), or take
   them from a CI run of the commit.
4. Package the source: `./scripts/release/package-corresponding-source.ps1` (about 430 MB; one archive
   covers all platforms).
5. Write `SHA256SUMS` over every file.
6. Create a **draft** GitHub release with the installers, the source archive, `SHA256SUMS` and
   `THIRD-PARTY-NOTICES.md`, then publish it. The source has to be available for as long as the
   installers are; see [licensing.md](licensing.md).

Nothing is signed unless certificates are configured; see [ci.md](ci.md).

## The WebView2 deployment choice

`bundle.windows.webviewInstallMode` is **`downloadBootstrapper`** (silent).

| Option                 | Size added                                            | Offline install                          | Chosen? |
| ---------------------- | ----------------------------------------------------- | ---------------------------------------- | ------- |
| `downloadBootstrapper` | ~2 MB                                                 | **no** — needs internet on first install | **yes** |
| `embedBootstrapper`    | ~2 MB                                                 | no (same bootstrapper, embedded)         | no      |
| `offlineInstaller`     | ~130 MB                                               | yes                                      | no      |
| `fixedRuntime`         | ~180 MB, per-app copy, **you must patch it yourself** | yes                                      | no      |
| `skip`                 | 0                                                     | app fails to start with no explanation   | no      |

Reasoning:

- Windows 11 and current Windows 10 already ship the Evergreen runtime, so most installs
  download nothing at all.
- `fixedRuntime` moves the browser-security update burden onto this project. For an
  application that renders user-supplied image data in a webview, shipping a runtime we would
  have to keep patched is the worst of the options.
- `offlineInstaller` triples the installer size for a case the Evergreen runtime already
  covers.

**Consequence that must be documented for users:** the first install on a machine with no
WebView2 runtime and no internet connection will fail. The product itself is fully offline
after installation — it makes no network requests — but the _installer_ may need the network
once. If an air-gapped deployment is required, rebuild with
`"webviewInstallMode": { "type": "offlineInstaller" }`; nothing else changes.

## Clean-machine checklist

`smoke-check.ps1`, `smoke-check.sh` and the `packaged_export` test cover layout, linkage, leaked
paths and conversion. These need a person:

### Install

| #   | Check                                                                                                                                        | Expected                                                                               |
| --- | -------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| 1.1 | Run the MSI. Does it install without elevation prompts beyond the expected one?                                                              | installs                                                                               |
| 1.2 | If WebView2 was absent: the bootstrapper downloads and installs it silently                                                                  | succeeds; **note that this step needs internet**                                       |
| 1.3 | Start-menu entry and (NSIS) desktop shortcut exist                                                                                           | yes                                                                                    |
| 1.4 | Installation directory contains `native/` with the libvips DLLs, `vips-modules-8.18/`, all twelve helper executables, and `native/licenses/` | yes — `scripts/release/smoke-check.ps1 -Path "<install dir>"` checks this mechanically |
| 1.5 | `THIRD-PARTY-NOTICES.md` and `LICENSE.txt` are installed                                                                                     | yes                                                                                    |
| 1.6 | Repeat 1.1 with the NSIS installer (`installMode: currentUser`, no elevation)                                                                | installs per-user                                                                      |

### Open

| #   | Check                                                                           | Expected                                                                                        |
| --- | ------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| 2.1 | Launch the app from the Start menu                                              | window appears; no console window flashes                                                       |
| 2.2 | No "code execution cannot proceed / VCRUNTIME140.dll was not found" dialog      | none                                                                                            |
| 2.3 | The capability matrix in the app reports the codecs the build actually contains | JPEG, PNG, WebP, AVIF, JXL, HEIC listed as available; anything gated shows its named constraint |
| 2.4 | Disconnect the network and restart                                              | the app works identically — it makes no network requests                                        |

### Import

| #   | Check                                                                                    | Expected                                                                         |
| --- | ---------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| 3.1 | Drag in a JPEG, a 16-bit PNG, an animated GIF, a multipage TIFF, a CMYK JPEG and an AVIF | all appear in the queue with correct dimensions, bit depth and page/frame counts |
| 3.2 | Drag in a malformed file (`fixtures/generated/malformed_truncated.jpg`)                  | a structured error, not a crash and not a silent skip                            |
| 3.3 | Import a file from a network share or a path with non-ASCII characters                   | works                                                                            |

### Preview

| #   | Check                                       | Expected                                                                                                                                       |
| --- | ------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| 4.1 | Select an item and open the preview         | renders; no blank pane                                                                                                                         |
| 4.2 | Change a codec setting                      | the preview updates and matches what an export with those settings produces                                                                    |
| 4.3 | Metrics (SSIMULACRA2 / Butteraugli) compute | numbers appear — these run the helper executables from `native/`, so this is what proves the helpers are reachable from the installed location |

### Export

| #   | Check                                                                                    | Expected                                                                        |
| --- | ---------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| 5.1 | Export JPEG (MozJPEG) and JPEG (Jpegli)                                                  | both produce files; reopen each in an independent viewer                        |
| 5.2 | Export PNG with palette quantisation                                                     | produces a file; colours are as expected                                        |
| 5.3 | Export WebP, AVIF and JPEG XL                                                            | all produce files; reopen each                                                  |
| 5.4 | Export **HEIC**                                                                          | produces a `.heic`; reopen it in Windows Photos or with the bundled `heif-info` |
| 5.5 | Export a verified-lossless mode and confirm the app reports it as numerically lossless   | reported and true                                                               |
| 5.6 | Export a batch of ~50 files to a directory that already contains one of the target names | the collision policy applies; no silent overwrite                               |
| 5.7 | Cancel a batch mid-run                                                                   | stops promptly; no partial file is left in place                                |
| 5.8 | Export to a read-only directory                                                          | structured error, not a crash                                                   |

### Uninstall

| #   | Check                                                                              | Expected                    |
| --- | ---------------------------------------------------------------------------------- | --------------------------- |
| 6.1 | Uninstall via Settings → Apps (MSI) and via the NSIS uninstaller                   | completes                   |
| 6.2 | The installation directory is gone, including `native/`                            | nothing left behind         |
| 6.3 | User settings/presets survive or are removed according to the documented behaviour | matches the documentation   |
| 6.4 | Reinstall over the top of an existing installation                                 | works; no leftover old DLLs |
