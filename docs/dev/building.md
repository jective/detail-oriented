# Building

All platforms need [Rust](https://rustup.rs) 1.96.0, Node 24, pnpm 9.15.4 and Git. The image
engines are fetched or compiled into `native/`, which is not tracked in Git.

## Windows x64

Also needed: Visual Studio Build Tools with the C++ workload, and PowerShell 7.

```powershell
./scripts/fetch-native.ps1              # pinned libvips, libjxl and libavif builds
./scripts/native/bootstrap-tools.ps1    # portable cmake, ninja and nasm into tools/
./scripts/native/build-all.ps1          # Jpegli and HEIC helpers, 20-40 minutes
pnpm install --frozen-lockfile

./scripts/stage-sidecar.ps1 -Profile debug
pnpm exec tauri dev                     # run the app
```

The two middle steps are optional: without them the app runs but cannot use Jpegli or HEIC.

Installers, in one PowerShell session:

```powershell
./scripts/release/release-rustflags.ps1 -Apply
./scripts/stage-sidecar.ps1 -Profile release
pnpm exec tauri build --bundles 'msi,nsis'
./scripts/release/smoke-check.ps1 -Msi (Get-Item target/release/bundle/msi/*.msi)
```

## macOS (Apple Silicon)

Also needed: the Xcode command line tools, and
`brew install cmake ninja nasm jq pkg-config autoconf automake libtool`. Homebrew supplies build
tools only; the script ignores its libraries.

## Linux x86-64

On Ubuntu 24.04:

```bash
sudo apt install build-essential cmake ninja-build nasm jq pkg-config patchelf gperf autoconf \
  automake libtool gettext python3-venv libglib2.0-dev libwebkit2gtk-4.1-dev librsvg2-dev \
  libxdo-dev libssl-dev xvfb
```

The package uses the system's GTK, WebKitGTK and GLib, so it needs a distribution at least as new
as the one it was built on.

## macOS and Linux steps

```bash
./scripts/fetch-native.sh               # compiles every engine from pinned source
pnpm install --frozen-lockfile
./scripts/release/build-unix.sh         # .app and .dmg, or .deb
./scripts/release/smoke-check.sh
```

For `cargo` commands outside `build-unix.sh`, set `DEP_JXL_LIB` as `fetch-native.sh` prints when it
finishes. If a component fails, fix it and rerun: finished components are kept.

## Checks

The desktop crate compiles only once a worker is staged in `src-tauri/binaries` and the interface is
built (`pnpm build`), so follow the steps for your system first.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm typecheck && pnpm lint && pnpm test
cargo deny check
pwsh scripts/licenses/gen-notices.ps1 -Check    # after changing a dependency
```

On Windows, first put the engines on the path: `$env:PATH = "$PWD/native/win-x64/bin;$env:PATH"`.

`cargo test -p do-worker --test packaged_export` converts an image to every format. Set
`DO_PACKAGED_WORKER` and `DO_PACKAGED_NATIVE` to run it against an installed copy of the app.

Releases are described in [release.md](release.md).
