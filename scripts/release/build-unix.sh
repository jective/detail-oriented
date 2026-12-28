#!/usr/bin/env bash
# Build the release installers on macOS or Linux. Run scripts/fetch-native.sh first.
#
# Usage: scripts/release/build-unix.sh [--bundles app,dmg | deb]
#
# The macOS bundle gets an ad-hoc signature unless APPLE_SIGNING_IDENTITY is set. Apple Silicon
# refuses to run unsigned code at all; an ad-hoc signature satisfies that, but Gatekeeper still
# asks the user, because it is not a Developer ID.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
ROOT="$PWD"

case "$(uname -s)" in
  Darwin) PLATFORM=mac-arm64; BUNDLES=app,dmg; export MACOSX_DEPLOYMENT_TARGET=12.0
          export CI=true  # lay the .dmg out without scripting Finder
          export APPLE_SIGNING_IDENTITY="${APPLE_SIGNING_IDENTITY:--}" ;;
  Linux)  PLATFORM=linux-x64; BUNDLES=deb
          # No AppImage: it would redistribute about a hundred of the build machine's libraries
          # (WebKitGTK, GTK, GStreamer), and their source would have to be published with it.
          export LD_LIBRARY_PATH="$ROOT/native/linux-x64/bin${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
esac
[[ "${1:-}" == "--bundles" ]] && BUNDLES="$2"
[[ -d "native/$PLATFORM/lib" && -d native/dist ]] || { echo "run scripts/fetch-native.sh first" >&2; exit 2; }

export DEP_JXL_LIB="$ROOT/native/$PLATFORM/lib"
TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"

# This variable replaces the flags in .cargo/config.toml, which is intended: those rpaths are for
# running from target/, and in a shipped app they would point at folders beside it. The rpaths of
# the installed layout come from build.rs. The remaps and stripping keep the builder's
# directories out of the binaries.
CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
FLAGS=(--remap-path-prefix="$CARGO_DIR/registry=/cargo-registry" --remap-path-prefix="$CARGO_DIR/git=/cargo-git"
  --remap-path-prefix="$ROOT=/detailoriented" -Cstrip=symbols)
CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f'; echo "${FLAGS[*]}")"
export CARGO_ENCODED_RUSTFLAGS
export CFLAGS="-ffile-prefix-map=$CARGO_DIR/registry=/cargo-registry -ffile-prefix-map=$ROOT=/detailoriented"
export CXXFLAGS="$CFLAGS"

cargo build -p do-worker --release
mkdir -p src-tauri/binaries
install -m 755 target/release/do-worker "src-tauri/binaries/do-worker-$TRIPLE"
CONFIG=()
if [[ "${APPLE_SIGNING_IDENTITY:-}" == - ]]; then
  # Under the hardened runtime an ad-hoc signed program may not load ad-hoc signed libraries.
  CONFIG=(--config '{"bundle":{"macOS":{"hardenedRuntime":false}}}')
fi
pnpm exec tauri build --bundles "$BUNDLES" ${CONFIG[@]+"${CONFIG[@]}"}
find target/release/bundle -maxdepth 2 \( -name '*.dmg' -o -name '*.deb' -o -name '*.app' \) -print
