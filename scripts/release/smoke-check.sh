#!/usr/bin/env bash
# Check that a built macOS or Linux bundle is self-contained. Counterpart of smoke-check.ps1.
#
#   layout    the app, the worker, every engine and the licence texts are inside
#   linkage   nothing is loaded from Homebrew, /usr/local or the build tree
#   paths     no file contains the builder's home or repository path
#   engines   the packaged app starts with an empty environment and finds its engines
#
# Usage: scripts/release/smoke-check.sh [.app | extracted .deb root]
# Default: the .app or the .deb under target/release/bundle.
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OS="$(uname -s)"; TARGET="${1:-}"; fail=0
ok()  { printf '  ok    %s\n' "$*"; }
bad() { printf '  FAIL  %s\n' "$*"; fail=1; }

if [[ $OS == Darwin ]]; then
  APP="${TARGET:-$(find "$ROOT/target/release/bundle/macos" -maxdepth 1 -name '*.app' | head -1)}"
  MAIN="$APP/Contents/MacOS/detail-oriented"; WORKER="$APP/Contents/MacOS/do-worker"
  NATIVE="$APP/Contents/Resources/native"; VIPS=libvips.42.dylib
else
  APP="$TARGET"
  if [[ -z "$APP" ]]; then
    APP="$(mktemp -d)"; trap 'rm -rf "$APP"' EXIT
    dpkg-deb -x "$(find "$ROOT/target/release/bundle/deb" -name '*.deb' | head -1)" "$APP"
  fi
  MAIN="$APP/usr/bin/detail-oriented"; WORKER="$APP/usr/bin/do-worker"
  NATIVE="$APP/usr/lib/DetailOriented Pro/native"; VIPS=libvips.so.42
fi
echo "checking $APP"

for f in "$MAIN" "$WORKER" "$NATIVE/$VIPS" "$NATIVE/licenses/native-versions.json"; do
  [[ -e "$f" ]] && ok "${f#"$APP"/}" || bad "missing ${f#"$APP"/}"
done
for t in cjxl djxl jxlinfo ssimulacra2 butteraugli_main avifenc avifdec cjpegli djpegli heif-enc heif-dec heif-info; do
  [[ -x "$NATIVE/$t" ]] || bad "missing engine $t"
done

while IFS= read -r -d '' f; do
  case "$(file -b "$f")" in *Mach-O*|*ELF*) ;; *) continue ;; esac
  if [[ $OS == Darwin ]]; then
    deps="$(otool -L "$f" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/|@rpath/|@executable_path/|@loader_path/)')"
  else
    deps="$(env -i PATH=/usr/bin:/bin ldd "$f" 2>/dev/null | grep -E "not found|/usr/local|$ROOT")"
  fi
  [[ -z "$deps" ]] || bad "${f#"$APP"/} loads: $deps"
  if [[ $OS == Darwin ]]; then rpaths="$(otool -l "$f" | awk '/LC_RPATH/{r=1} r&&/ path /{print $2; r=0}')"
  else rpaths="$(readelf -d "$f" | sed -n 's/.*runpath: \[\(.*\)\]/\1/p')"; fi
  [[ "$rpaths" != *native/mac-arm64* && "$rpaths" != *native/linux-x64* ]] || bad "${f#"$APP"/} has a development rpath"
  leak="$(LC_ALL=C grep -a -m1 -o -F -e "$HOME/" -e "$ROOT" "$f" | head -1)"
  [[ -z "$leak" ]] || bad "${f#"$APP"/} contains the path $leak"
done < <(find "$APP" -type f -print0)
[[ $fail -eq 0 ]] && ok "linkage and paths"

run=(env -i HOME="$HOME" PATH=/usr/bin:/bin LANG=C.UTF-8)
[[ $OS == Linux ]] && run+=(LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a)
out="$("${run[@]}" "$MAIN" --smoke 2>&1)"; code=$?
line="$(grep '^smoke:' <<<"$out")"
[[ $code -eq 0 ]] && ok "$line" || bad "--smoke exited $code: ${line:-$(tail -5 <<<"$out")}"

[[ $fail -eq 0 ]] && echo "PASSED" || { echo "FAILED"; exit 1; }
