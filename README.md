# DetailOriented Pro

Offline image compression and conversion for Windows, macOS and Linux. It shows you exactly what
an export will look like and how large it will be before you write it, and tells you when
something is being thrown away.

![Comparing a JPEG with its WebP export](docs/images/exact-preview.png)

- **Formats:** reads and writes JPEG, PNG, APNG, WebP, AVIF, JPEG XL, HEIC, TIFF, GIF, BMP, ICO,
  QOI and PNM; also reads SVG, PSD, EXR and JPEG 2000.
- **Exact previews:** split, side-by-side, toggle, loupe and difference views of the real encoded
  file, not an estimate.
- **Real lossless:** lossless modes are checked by decoding the result again. JPEGs can be stored
  as JPEG XL and restored byte for byte.
- **Optimise to a target:** search for the setting that meets a file size, a measured quality
  score (SSIMULACRA2, Butteraugli), or both.
- **Batches:** folders, presets, per-file overrides, and no silent overwriting.
- **Private:** no account, no telemetry, no network requests.

![Searching for the best quality under a size limit](docs/images/optimize-to-target.png)

## Download

Get the installer for your system from the
[latest release](https://github.com/jective/detail-oriented/releases/latest). Each
release lists SHA-256 checksums.

The installers are **not code-signed**, so your system will warn you the first time.

| System                                                        | File                                                            | First launch                                                                                                                                    |
| ------------------------------------------------------------- | --------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| Windows 10 (1809 or later) or 11, x64                         | `…x64-setup.exe` (just for you) or `…x64_en-US.msi` (all users) | On "Windows protected your PC", choose **More info → Run anyway**.                                                                              |
| macOS 12 or later, Apple Silicon                              | `…aarch64.dmg`                                                  | Drag the app to Applications and open it once. When macOS blocks it, go to **System Settings → Privacy & Security** and choose **Open Anyway**. |
| Ubuntu 24.04 or a similarly recent Debian-based Linux, x86-64 | `…amd64.deb`                                                    | `sudo apt install ./DetailOriented*.deb`                                                                                                        |

There is no build for Intel Macs, Windows on ARM or other Linux package formats. On Windows the
installer may need the internet once, to fetch Microsoft's WebView2 runtime if it is missing.

New to the app? Start with the [manual](docs/user/MANUAL.md).

## Build it yourself

See [docs/dev/building.md](docs/dev/building.md) for Windows, macOS and Linux steps, and
[CONTRIBUTING.md](CONTRIBUTING.md) if you want to change something.

## Licence

[GPL-3.0-or-later](LICENSE). The app includes many other open-source components; they are listed
with their licences in [THIRD-PARTY-NOTICES.md](third_party/THIRD-PARTY-NOTICES.md), and every
release includes their source.

HEIC uses HEVC (through x265), which is covered by patents in some countries; this licence grants
no rights to them. See [HEIC](docs/user/heic.md).
