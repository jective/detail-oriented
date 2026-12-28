# Continuous integration

One workflow, `.github/workflows/ci.yml`, runs on pushes to `main`, on pull requests and by hand.

| Job                            | Runner                 | What it does                                                                                                                                                                                    |
| ------------------------------ | ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Licences and notices           | Ubuntu 24.04           | `cargo deny`, notices are current, licence texts match their hashes                                                                                                                             |
| Windows x64, debug and release | Windows 2022           | fmt, clippy, all Rust and frontend tests; the release leg also builds both installers, checks them, installs the app, converts an image to every format, uninstalls it, and packages the source |
| macOS arm64, Linux x86-64      | macOS 15, Ubuntu 24.04 | builds the engines from source, clippy, Rust tests, installers, packaged checks                                                                                                                 |

The macOS and Linux jobs compile every engine when the cache is empty. While the repository is
private, where minutes are billed, they run only when started by hand.

## Caches

- Native engines: keyed on the manifest, patches and build scripts, so changing a pin rebuilds.
- Cargo: keyed on the lockfile, workspace manifest, `.cargo/config.toml` and compiler version.

The Jpegli and HEIC helpers are compiled in the Windows job. MSVC embeds a timestamp, so their
hashes cannot match the ones in `native-manifest.json`; `verify-native.ps1 -RebuiltHelpers` skips
that one comparison.

## Signing

Optional, through repository secrets. Without them the Windows job succeeds and says the installers
are unsigned.

| Secret                                                | Purpose                        |
| ----------------------------------------------------- | ------------------------------ |
| `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD` | base64 `.pfx` and its password |
| `WINDOWS_TIMESTAMP_URL` (variable)                    | defaults to DigiCert's service |

macOS builds get an ad-hoc signature. `build-unix.sh` uses `APPLE_SIGNING_IDENTITY` if it is set.
