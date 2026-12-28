#!/usr/bin/env bash
# Build the native engines for macOS (arm64) or Linux (x86_64) from pinned sources.
#
# The counterpart of scripts/fetch-native.ps1. Upstream publishes no libvips bundle for these
# platforms, so everything in third_party/native-manifest.json ("unix" and
# "built_from_source") is downloaded, checked against its SHA-256 or commit, and compiled.
#
#   native/<platform>/bin/       libvips, libjxl, GLib (macOS only), the helper executables
#   native/<platform>/lib/       link-time names for libjxl (point DEP_JXL_LIB here)
#   native/<platform>/licenses/  licence texts taken from the sources that were compiled
#   native/dist/                 the flat runtime payload the Tauri bundler ships
#
# Third-party code is linked statically into libvips or the helper that uses it. The only
# shared libraries are libvips, libjxl and GLib. On Linux, GLib is the system copy.
#
# Build machine needs: a C/C++ toolchain, cmake, ninja, nasm, pkg-config, jq, git, python3.
# macOS: brew install cmake ninja nasm pkg-config jq
# Ubuntu: apt install build-essential cmake ninja-build nasm pkg-config jq git python3-venv \
#         libglib2.0-dev zlib1g-dev patchelf
#
# Usage: scripts/fetch-native.sh [--clean]
# Re-running resumes: a finished component leaves a stamp. Logs: target/native-build/<platform>/logs
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="$ROOT/third_party/native-manifest.json"
DOWNLOADS="$ROOT/vendor/downloads"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) PLATFORM=mac-arm64; OS=mac ;;
  Linux-x86_64) PLATFORM=linux-x64; OS=linux ;;
  *) echo "unsupported host $(uname -s)-$(uname -m); see docs/dev/native-deps.md" >&2; exit 2 ;;
esac

WORK="$ROOT/target/native-build/$PLATFORM"
[[ "${1:-}" == "--clean" ]] && rm -rf "$WORK"
PREFIX="$WORK/prefix"; SRC="$WORK/src"; BLD="$WORK/build"; LOGS="$WORK/logs"; STAMPS="$WORK/stamps"
OUT="$ROOT/native/$PLATFORM"; DIST="$ROOT/native/dist"
mkdir -p "$DOWNLOADS" "$PREFIX/lib/pkgconfig" "$PREFIX/include" "$SRC" "$BLD" "$LOGS" "$STAMPS"

for t in jq cmake ninja git python3 pkg-config; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 2; }
done

if [[ ! -x "$WORK/venv/bin/meson" ]]; then
  python3 -m venv "$WORK/venv"
  "$WORK/venv/bin/pip" install -q meson==1.9.1 packaging==25.0
fi
export PATH="$WORK/venv/bin:$PATH"

# ---- compiler environment -------------------------------------------------------------------

# -ffile-prefix-map keeps the builder's directories out of __FILE__ strings.
COMMON="-O2 -fPIC -ffile-prefix-map=$ROOT=/detailoriented"
if [[ $OS == mac ]]; then
  export MACOSX_DEPLOYMENT_TARGET=12.0
  COMMON="$COMMON -mmacosx-version-min=12.0"
  export LDFLAGS="-mmacosx-version-min=12.0"
  export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
  CXXLIB=-lc++
  JOBS="$(sysctl -n hw.ncpu)"
  # Never pick up Homebrew libraries: they would not exist on a user's machine.
  PLATFORM_CMAKE=(-DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 -DCMAKE_FIND_FRAMEWORK=NEVER
    "-DCMAKE_IGNORE_PREFIX_PATH=/opt/homebrew;/usr/local;/opt/local")
else
  export LDFLAGS=""
  export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
  CXXLIB=-lstdc++
  JOBS="$(nproc)"
  PLATFORM_CMAKE=()
fi
export CFLAGS="$COMMON" CXXFLAGS="$COMMON"
# Components in one phase build at the same time, so share the cores between them.
SLOT_JOBS=$(( JOBS / 3 > 2 ? JOBS / 3 : 2 ))

# ---- helpers --------------------------------------------------------------------------------

mf() { jq -r "$1" "$MANIFEST"; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

# source_of <id>: download, verify and unpack a pinned archive into $SRC/<id>.
source_of() {
  local id="$1" url file want archive
  [[ -f "$SRC/$id/.unpacked" ]] && return 0
  IFS=$'\t' read -r url file want < <(mf ".unix.from_source[]|select(.id==\"$id\")|[.url,.file,.sha256]|@tsv")
  archive="$DOWNLOADS/$file"
  [[ -f "$archive" ]] || { curl -fsSL --retry 3 -o "$archive.$$" "$url"; mv "$archive.$$" "$archive"; }
  if [[ "$(sha256 "$archive")" != "$want" ]]; then
    echo "SHA-256 mismatch for $file (expected $want, got $(sha256 "$archive"))" >&2
    rm -f "$archive"; return 1
  fi
  rm -rf "${SRC:?}/$id"; mkdir -p "$SRC/$id"
  tar -xf "$archive" -C "$SRC/$id" --strip-components=1
  touch "$SRC/$id/.unpacked"
}

# checkout_of <id>: clone a built_from_source entry at its commit and apply our patches.
checkout_of() {
  local id="$1" dir="$SRC/$1-git" repo commit p
  repo="$(mf ".built_from_source[]|select(.id==\"$id\")|.repo")"
  commit="$(mf ".built_from_source[]|select(.id==\"$id\")|.commit")"
  if [[ ! -f "$dir/.unpacked" ]]; then
    rm -rf "$dir"; git init -q "$dir"
    git -C "$dir" fetch -q --depth 1 "$repo" "$commit" || git -C "$dir" fetch -q "$repo" "$commit" \
      || git -C "$dir" fetch -q --tags "$repo" '+refs/heads/*:refs/remotes/o/*'
    git -C "$dir" -c advice.detachedHead=false checkout -q "$commit"
    while IFS= read -r p; do
      [[ -n "$p" ]] || continue
      if git -C "$dir" apply --check --ignore-whitespace "$ROOT/$p"; then
        git -C "$dir" apply --ignore-whitespace "$ROOT/$p"
      else
        echo "patch $p does not apply to $id" >&2; return 1
      fi
    done < <(mf ".built_from_source[]|select(.id==\"$id\")|(.patches//[])[]|.file")
    touch "$dir/.unpacked"
  fi
}

cm() {  # cm <name> <source dir> [cmake args]
  local name="$1" src="$2"; shift 2
  cmake -S "$src" -B "$BLD/$name" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_PREFIX_PATH="$PREFIX" \
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTING=OFF ${PLATFORM_CMAKE[@]+"${PLATFORM_CMAKE[@]}"} "$@"
  cmake --build "$BLD/$name" --parallel "$SLOT_JOBS"
  cmake --install "$BLD/$name"
}
ms() {  # ms <name> <source dir> [meson args]
  local name="$1" src="$2"; shift 2
  rm -rf "${BLD:?}/$name"
  meson setup "$BLD/$name" "$src" --prefix="${MS_PREFIX:-$PREFIX}" --libdir=lib --buildtype=release \
    --default-library=static --wrap-mode=nodownload "$@"
  meson compile -C "$BLD/$name" -j "$SLOT_JOBS"
  meson install -C "$BLD/$name" ${MS_PREFIX:+--destdir "$WORK/stage-$name"}
}
ac() {  # ac <name> <source dir> [configure args]
  local name="$1" src="$2"; shift 2
  rm -rf "${BLD:?}/$name"; mkdir -p "$BLD/$name"
  (cd "$BLD/$name" && "$src/configure" --prefix="${AC_PREFIX:-$PREFIX}" --libdir="${AC_PREFIX:-$PREFIX}/lib" \
    --disable-shared --enable-static "$@" && make -j "$SLOT_JOBS" &&
    make install ${AC_PREFIX:+DESTDIR="$WORK/stage-$name"})
}

# ImageMagick and libvips compile their install prefix into the library. Give them a neutral
# one, install to a staging directory, and copy the result into the real prefix.
NEUTRAL=/nonexistent/detailoriented-engines
unstage() {  # unstage <staging dir>
  cp -R "$1$NEUTRAL/." "$PREFIX/"
  grep -rl "$NEUTRAL" "$PREFIX/lib/pkgconfig" | while read -r pc; do
    sed "s|$NEUTRAL|$PREFIX|g" "$pc" >"$pc.new"; mv "$pc.new" "$pc"
  done || true
}

# phase <component>...: build the listed components concurrently; stop if any fails.
phase() {
  local c pids=() names=() i bad=0
  for c in "$@"; do
    if [[ -f "$STAMPS/$c" ]]; then echo "  $c (done)"; continue; fi
    ( set -euo pipefail; "build_$c"; touch "$STAMPS/$c" ) >"$LOGS/$c.log" 2>&1 &
    pids+=($!); names+=("$c")
  done
  for i in ${pids[@]+"${!pids[@]}"}; do
    if wait "${pids[$i]}"; then echo "  ${names[$i]}"
    else echo "  ${names[$i]} FAILED: $LOGS/${names[$i]}.log" >&2; tail -25 "$LOGS/${names[$i]}.log" >&2; bad=1; fi
  done
  [[ $bad -eq 0 ]] || exit 1
}

# ---- components -----------------------------------------------------------------------------

build_zstd() { source_of zstd; cm zstd "$SRC/zstd/build/cmake" -DZSTD_BUILD_PROGRAMS=OFF -DZSTD_BUILD_SHARED=OFF -DZSTD_BUILD_STATIC=ON; }
build_libffi() { source_of libffi; ac libffi "$SRC/libffi" --disable-docs --disable-multi-os-directory; }
build_pcre2() { source_of pcre2; cm pcre2 "$SRC/pcre2" -DPCRE2_BUILD_PCRE2GREP=OFF -DPCRE2_BUILD_TESTS=OFF -DPCRE2_SUPPORT_UNICODE=ON -DPCRE2_SUPPORT_JIT=OFF; }
build_glib() {
  source_of glib; source_of proxy-libintl
  # GLib takes intl as a Meson subproject; hand it our verified copy instead of a download.
  cp -R "$SRC/proxy-libintl" "$SRC/glib/subprojects/$(sed -n 's/^directory *= *//p' "$SRC/glib/subprojects/proxy-libintl.wrap")"
  ms glib "$SRC/glib" --default-library=shared -Dproxy-libintl:default_library=static -Dtests=false -Dintrospection=disabled \
    -Dnls=disabled -Ddocumentation=false -Dman-pages=disabled -Ddtrace=disabled \
    -Dsysprof=disabled -Dglib_debug=disabled -Dbsymbolic_functions=true
}
build_expat() { source_of expat; cm expat "$SRC/expat" -DEXPAT_BUILD_TOOLS=OFF -DEXPAT_BUILD_EXAMPLES=OFF -DEXPAT_BUILD_TESTS=OFF -DEXPAT_SHARED_LIBS=OFF; }
build_lcms2() { source_of lcms2; ac lcms2 "$SRC/lcms2" --without-jpeg --without-tiff --without-zlib; }
build_libexif() { source_of libexif; ac libexif "$SRC/libexif" --disable-nls --disable-docs; }
build_mozjpeg() { source_of mozjpeg; cm mozjpeg "$SRC/mozjpeg" -DENABLE_SHARED=OFF -DENABLE_STATIC=ON -DPNG_SUPPORTED=OFF -DWITH_TURBOJPEG=OFF; }
build_libpng() { source_of libpng; cm libpng "$SRC/libpng" -DPNG_SHARED=OFF -DPNG_STATIC=ON -DPNG_FRAMEWORK=OFF -DPNG_TESTS=OFF -DPNG_TOOLS=OFF; }
build_brotli() { source_of brotli; cm brotli "$SRC/brotli" -DBROTLI_DISABLE_TESTS=ON -DBROTLI_BUILD_TOOLS=OFF; }
build_highway() { source_of highway; cm highway "$SRC/highway" -DHWY_ENABLE_TESTS=OFF -DHWY_ENABLE_EXAMPLES=OFF -DHWY_ENABLE_CONTRIB=ON; }
build_libwebp() {
  source_of libwebp
  cm libwebp "$SRC/libwebp" -DWEBP_BUILD_LIBWEBPMUX=ON -DWEBP_BUILD_ANIM_UTILS=OFF -DWEBP_BUILD_CWEBP=OFF \
    -DWEBP_BUILD_DWEBP=OFF -DWEBP_BUILD_GIF2WEBP=OFF -DWEBP_BUILD_IMG2WEBP=OFF -DWEBP_BUILD_VWEBP=OFF \
    -DWEBP_BUILD_WEBPINFO=OFF -DWEBP_BUILD_WEBPMUX=OFF -DWEBP_BUILD_EXTRAS=OFF
}
build_libtiff() {
  source_of libtiff
  cm libtiff "$SRC/libtiff" -Dtiff-tools=OFF -Dtiff-tests=OFF -Dtiff-contrib=OFF -Dtiff-docs=OFF -Dtiff-cxx=OFF \
    -Djpeg=ON -Dzlib=ON -Dzstd=ON -Dwebp=ON -Djbig=OFF -Dlerc=OFF -Dlzma=OFF -Dlibdeflate=OFF
}
build_cgif() { source_of cgif; ms cgif "$SRC/cgif" -Dtests=false -Dexamples=false; }
build_libimagequant() { source_of libimagequant; ms libimagequant "$SRC/libimagequant"; }
build_openjpeg() { source_of openjpeg; cm openjpeg "$SRC/openjpeg" -DBUILD_CODEC=OFF -DBUILD_STATIC_LIBS=ON; }
build_imath() { source_of imath; cm imath "$SRC/imath"; }
build_openexr() { source_of openexr; cm openexr "$SRC/openexr" -DOPENEXR_BUILD_TOOLS=OFF -DOPENEXR_INSTALL_EXAMPLES=OFF -DOPENEXR_INSTALL_TOOLS=OFF; }
build_aom() { source_of aom; cm aom "$SRC/aom" -DENABLE_TESTS=0 -DENABLE_TOOLS=0 -DENABLE_EXAMPLES=0 -DENABLE_DOCS=0; }
build_dav1d() { source_of dav1d; ms dav1d "$SRC/dav1d" -Denable_tools=false -Denable_tests=false; }
build_imagemagick() {
  source_of imagemagick
  rm -rf "$WORK/stage-imagemagick"
  AC_PREFIX="$NEUTRAL" PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig" ac imagemagick "$SRC/imagemagick" \
    --disable-openmp --disable-docs --disable-deprecated --enable-hdri --with-quantum-depth=16 \
    --without-utilities --without-magick-plus-plus --without-perl --without-x --without-bzlib \
    --without-djvu --without-dps --without-fftw --without-flif --without-fontconfig --without-freetype \
    --without-gslib --without-gvc --without-heic --without-jbig --without-jpeg --without-jxl --without-lcms \
    --without-lqr --without-lzma --without-openexr --without-openjp2 --without-pango --without-png \
    --without-raqm --without-raw --without-rsvg --without-tiff --without-uhdr --without-webp --without-wmf \
    --without-xml --without-zip --without-zstd --without-ltdl --with-zlib
  unstage "$WORK/stage-imagemagick"
}

# x265 as one 8/10/12-bit archive, the same multilib arrangement as scripts/native/build-heif.ps1.
build_x265() {
  checkout_of x265
  local s="$SRC/x265-git/source" d flags lib
  for d in 12 10 8; do
    case $d in
      12) flags=(-DHIGH_BIT_DEPTH=ON -DMAIN12=ON -DEXPORT_C_API=OFF) ;;
      10) flags=(-DHIGH_BIT_DEPTH=ON -DMAIN12=OFF -DEXPORT_C_API=OFF) ;;
      8)  flags=(-DLINKED_10BIT=ON -DLINKED_12BIT=ON
            "-DEXTRA_LIB=$BLD/x265-10/libx265.a;$BLD/x265-12/libx265.a") ;;
    esac
    cmake -S "$s" -B "$BLD/x265-$d" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$PREFIX" \
      -DCMAKE_POLICY_VERSION_MINIMUM=3.5 ${PLATFORM_CMAKE[@]+"${PLATFORM_CMAKE[@]}"} \
      -DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DENABLE_PIC=ON -DENABLE_HDR10_PLUS=OFF -DENABLE_LIBVMAF=OFF \
      -DENABLE_LIBNUMA=OFF "${flags[@]}"
    cmake --build "$BLD/x265-$d" --parallel "$SLOT_JOBS" --target x265-static
  done
  cmake --install "$BLD/x265-8"
  lib="$PREFIX/lib/libx265.a"; rm -f "$lib"
  if [[ $OS == mac ]]; then
    libtool -static -o "$lib" "$BLD/x265-8/libx265.a" "$BLD/x265-10/libx265.a" "$BLD/x265-12/libx265.a"
  else
    printf 'CREATE %s\nADDLIB %s\nADDLIB %s\nADDLIB %s\nSAVE\nEND\n' "$lib" \
      "$BLD/x265-8/libx265.a" "$BLD/x265-10/libx265.a" "$BLD/x265-12/libx265.a" | ar -M
  fi
}
build_libde265() {
  checkout_of libde265
  cm libde265 "$SRC/libde265-git" -DENABLE_SDL=OFF -DENABLE_DECODER=OFF -DENABLE_ENCODER=OFF \
    -DENABLE_SHERLOCK265=OFF -DENABLE_INTERNAL_DEVELOPMENT_TOOLS=OFF
}

HEIF_OFF=(-DENABLE_PLUGIN_LOADING=OFF -DWITH_X264=OFF -DWITH_DAV1D=OFF -DWITH_RAV1E=OFF -DWITH_SvtEnc=OFF
  -DWITH_KVAZAAR=OFF -DWITH_UVG266=OFF -DWITH_VVDEC=OFF -DWITH_VVENC=OFF -DWITH_OpenH264_DECODER=OFF
  -DWITH_OpenH264_ENCODER=OFF -DWITH_FFMPEG_DECODER=OFF -DWITH_OpenJPEG_DECODER=OFF -DWITH_OpenJPEG_ENCODER=OFF
  -DWITH_OPENJPH_DECODER=OFF -DWITH_OPENJPH_ENCODER=OFF -DWITH_UNCOMPRESSED_CODEC=OFF
  -DWITH_HEADER_COMPRESSION=OFF -DWITH_LIBSHARPYUV=OFF -DWITH_GDK_PIXBUF=OFF -DWITH_EXAMPLE_HEIF_THUMB=OFF
  -DWITH_EXAMPLE_HEIF_VIEW=OFF -DBUILD_DOCUMENTATION=OFF -DCMAKE_DISABLE_FIND_PACKAGE_TIFF=TRUE)
# libvips gets an AV1-only libheif, as on Windows; HEVC lives only in the helper executables.
build_libheif_vips() {
  checkout_of libheif
  cm libheif-vips "$SRC/libheif-git" "${HEIF_OFF[@]}" -DWITH_X265=OFF -DWITH_LIBDE265=OFF \
    -DWITH_AOM_DECODER=ON -DWITH_AOM_ENCODER=ON -DWITH_EXAMPLES=OFF
}
build_heif_tools() {
  checkout_of libheif
  cm heif-tools "$SRC/libheif-git" "${HEIF_OFF[@]}" -DWITH_X265=ON -DWITH_X265_PLUGIN=OFF -DWITH_LIBDE265=ON \
    -DWITH_LIBDE265_PLUGIN=OFF -DWITH_AOM_DECODER=OFF -DWITH_AOM_ENCODER=OFF -DWITH_EXAMPLES=ON \
    -DWITH_JPEG_DECODER=ON -DWITH_JPEG_ENCODER=ON -DCMAKE_INSTALL_PREFIX="$WORK/heif-tools"
}
build_avif_tools() {
  source_of libavif
  cm avif-tools "$SRC/libavif" -DAVIF_BUILD_APPS=ON -DAVIF_CODEC_AOM=SYSTEM -DAVIF_CODEC_DAV1D=SYSTEM \
    -DAVIF_LIBYUV=LOCAL -DAVIF_LIBSHARPYUV=SYSTEM -DAVIF_JPEG=SYSTEM -DAVIF_ZLIBPNG=SYSTEM -DAVIF_LIBXML2=OFF \
    -DCMAKE_INSTALL_PREFIX="$WORK/avif-tools"
}
build_jpegli() {
  local d="$SRC/jpegli-git"
  checkout_of jpegli
  git -C "$d" submodule update --init --depth 1 third_party/highway third_party/lcms third_party/libpng \
    third_party/zlib third_party/libjpeg-turbo
  cmake -S "$d" -B "$BLD/jpegli" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
    ${PLATFORM_CMAKE[@]+"${PLATFORM_CMAKE[@]}"} -DBUILD_TESTING=OFF -DBUILD_SHARED_LIBS=OFF \
    -DJPEGLI_BUNDLE_LIBPNG=ON -DJPEGLI_ENABLE_SJPEG=OFF -DJPEGLI_ENABLE_OPENEXR=OFF -DJPEGLI_ENABLE_JNI=OFF \
    -DJPEGLI_ENABLE_DOXYGEN=OFF -DJPEGLI_ENABLE_MANPAGES=OFF -DJPEGLI_ENABLE_BENCHMARK=OFF
  cmake --build "$BLD/jpegli" --parallel "$SLOT_JOBS" --target cjpegli djpegli
}
build_libjxl() {
  local d="$SRC/libjxl"
  if [[ ! -f "$d/.unpacked" ]]; then
    rm -rf "$d"
    git clone -q --depth 1 --branch "$(mf '.unix.from_source[]|select(.id=="libjxl")|.ref')" \
      "$(mf '.unix.from_source[]|select(.id=="libjxl")|.repo')" "$d"
    git -C "$d" submodule update --init --depth 1 third_party/skcms
    touch "$d/.unpacked"
  fi
  # One tool names the static brotli archives in an order GNU ld cannot resolve; repeat the last one.
  cm libjxl "$d" "-DCMAKE_CXX_STANDARD_LIBRARIES=$PREFIX/lib/libbrotlicommon.a" -DBUILD_SHARED_LIBS=ON -DJPEGXL_ENABLE_TOOLS=ON -DJPEGXL_ENABLE_DEVTOOLS=ON \
    -DJPEGXL_FORCE_SYSTEM_BROTLI=ON -DJPEGXL_FORCE_SYSTEM_HWY=ON -DJPEGXL_ENABLE_SKCMS=ON \
    -DJPEGXL_ENABLE_BENCHMARK=OFF -DJPEGXL_ENABLE_EXAMPLES=OFF -DJPEGXL_ENABLE_MANPAGES=OFF \
    -DJPEGXL_ENABLE_DOXYGEN=OFF -DJPEGXL_ENABLE_JNI=OFF -DJPEGXL_ENABLE_PLUGINS=OFF -DJPEGXL_ENABLE_SJPEG=OFF \
    -DJPEGXL_ENABLE_OPENEXR=OFF -DJPEGXL_ENABLE_VIEWERS=OFF -DJPEGXL_ENABLE_JPEGLI=OFF -DJPEGXL_ENABLE_FUZZERS=OFF
}

# Static archives list their own dependencies under *.private, which pkg-config hides from a
# shared-library link. Everything here is static, so publish them.
publish_private_deps() {
  local pc
  for pc in "$PREFIX"/lib/pkgconfig/*.pc; do
    case "$(basename "$pc")" in glib-*|gobject-*|gio-*|gmodule-*|gthread-*|girepository-*|vips*) continue ;; esac
    python3 - "$pc" "$CXXLIB" <<'PY'
import re, sys
path, cxx = sys.argv[1:]
text = open(path).read()
for pub in ("Libs", "Requires"):
    m = re.search(rf"^{pub}\.private:(.*)$", text, re.M)
    if not m:
        continue
    text = text.replace(m.group(0) + "\n", "").replace(m.group(0), "")
    extra = re.sub(r"-lstdc\+\+|-lc\+\+|-lgcc_s|-lgcc", lambda k: cxx if "c++" in k[0] else "", m.group(1)).strip()
    if not extra:
        continue
    if re.search(rf"^{pub}:", text, re.M):
        sep = ", " if pub == "Requires" else " "
        text = re.sub(rf"^{pub}:(.*)$", lambda k: f"{pub}:{k[1].rstrip()}{sep if k[1].strip() else ' '}{extra}", text, count=1, flags=re.M)
    else:
        text = text.rstrip("\n") + f"\n{pub}: {extra}\n"
open(path, "w").write(text)
PY
  done
}

build_libvips() {
  if [[ $OS == mac ]]; then
    # The macOS SDK has zlib but no zlib.pc, which libpng's pkg-config file requires.
    printf 'Name: zlib\nDescription: macOS system zlib\nVersion: 1.2.12\nLibs: -lz\nCflags:\n' \
      >"$PREFIX/lib/pkgconfig/zlib.pc"
  fi
  publish_private_deps
  source_of libvips
  local ld="$CXXLIB"
  # Keep the statically linked codecs private, so they cannot shadow another copy in-process.
  # (Not "ALL": that would also hide libvips' own symbols, which arrive through archives.)
  if [[ $OS == linux ]]; then
    ld="$ld -Wl,--exclude-libs,$(cd "$PREFIX/lib" && ls ./*.a | sed 's|^./||' | paste -sd:)"
  fi
  rm -rf "$WORK/stage-libvips"
  MS_PREFIX="$NEUTRAL" LDFLAGS="$LDFLAGS $ld" ms libvips "$SRC/libvips" --default-library=shared -Dauto_features=disabled \
    -Dmodules=disabled -Dcplusplus=false -Ddeprecated=false -Dexamples=false -Dintrospection=disabled \
    -Dheif-module=disabled -Djpeg-xl-module=disabled -Dmagick-module=disabled -Dmagick-features=load \
    -Djpeg=enabled -Dpng=enabled -Dwebp=enabled -Dtiff=enabled -Dheif=enabled -Djpeg-xl=enabled -Dlcms=enabled \
    -Dexif=enabled -Dimagequant=enabled -Dcgif=enabled -Dopenexr=enabled -Dopenjpeg=enabled -Dmagick=enabled \
    -Dhighway=enabled -Dzlib=enabled
  unstage "$WORK/stage-libvips"
}

# ---- build ----------------------------------------------------------------------------------

echo "native engines for $PLATFORM"
if [[ $OS == mac ]]; then
  phase zstd libffi pcre2 expat lcms2 libexif
  phase glib mozjpeg libpng brotli highway libwebp
else
  phase zstd expat lcms2 libexif mozjpeg libpng brotli highway libwebp
fi
phase libtiff cgif libimagequant openjpeg imath dav1d libde265
phase openexr aom imagemagick x265
checkout_of libheif  # shared by the next two, so fetch it before they start
phase libheif_vips heif_tools avif_tools jpegli libjxl
phase libvips

# ---- layout ---------------------------------------------------------------------------------

rm -rf "$OUT"; mkdir -p "$OUT/bin" "$OUT/lib" "$OUT/licenses"
put() { [[ -f "$1" ]] || { echo "not built: $1" >&2; exit 1; }; cp -L "$1" "$OUT/bin/$(basename "${2:-$1}")"; }
for t in cjxl djxl jxlinfo ssimulacra2 butteraugli_main; do
  put "$(find "$BLD/libjxl/tools" -type f -name "$t" | head -1)" "$t"
done
for t in avifenc avifdec; do put "$BLD/avif-tools/$t"; done
for t in cjpegli djpegli; do put "$(find "$BLD/jpegli" -type f -name "$t" | head -1)" "$t"; done
for t in heif-enc heif-dec heif-info; do put "$(find "$BLD/heif-tools" -type f -name "$t" | head -1)" "$t"; done
chmod 755 "$OUT"/bin/*

if [[ $OS == mac ]]; then
  for l in libvips.42 libjxl.0.12 libjxl_threads.0.12 libjxl_cms.0.12 libglib-2.0.0 libgobject-2.0.0 \
           libgmodule-2.0.0 libgio-2.0.0; do put "$PREFIX/lib/$l.dylib"; done
  # Every library is found beside whatever loads it.
  for f in "$OUT"/bin/*; do
    strip -x "$f" 2>/dev/null || true
    [[ "$f" == *.dylib ]] && install_name_tool -id "@rpath/$(basename "$f")" "$f" 2>/dev/null
    otool -L "$f" | tail -n +2 | awk '{print $1}' | grep "^$PREFIX/" | while read -r dep; do
      install_name_tool -change "$dep" "@rpath/$(basename "$dep")" "$f" 2>/dev/null
    done || true
    otool -l "$f" | awk '/LC_RPATH/{r=1} r&&/ path /{print $2; r=0}' | while read -r rp; do
      install_name_tool -delete_rpath "$rp" "$f" 2>/dev/null
    done || true
    install_name_tool -add_rpath @loader_path "$f" 2>/dev/null
    # GLib compiles in its install prefix; replace it with a path of equal length that cannot exist.
    P="$PREFIX" perl -0777 -pi -e '$p=$ENV{P}; $n="/nonexistent/"; $n.="x" x (length($p)-length($n)); s/\Q$p\E/$n/g' "$f"
    codesign --force --sign - "$f" 2>/dev/null
  done
  ln -s ../bin/libjxl.0.12.dylib "$OUT/lib/libjxl.dylib"
  ln -s ../bin/libjxl_threads.0.12.dylib "$OUT/lib/libjxl_threads.dylib"
else
  for l in libvips.so.42 libjxl.so.0.12 libjxl_threads.so.0.12 libjxl_cms.so.0.12; do put "$PREFIX/lib/$l"; done
  for f in "$OUT"/bin/*; do
    strip --strip-unneeded "$f"
    # patchelf leaves the old rpath string, a path on this machine, behind; blank it first.
    P="$PREFIX/lib" perl -0777 -pi -e 's/\Q$ENV{P}\E/"\0" x length($ENV{P})/ge' "$f"
    patchelf --set-rpath '$ORIGIN' "$f"
  done
  ln -s ../bin/libjxl.so.0.12 "$OUT/lib/libjxl.so"
  ln -s ../bin/libjxl_threads.so.0.12 "$OUT/lib/libjxl_threads.so"
fi

# ---- licence texts, from the trees that were compiled ---------------------------------------

for d in "$SRC"/*; do
  [[ -d "$d" ]] || continue
  id="$(basename "$d")"; id="${id%-git}"; mkdir -p "$OUT/licenses/$id"
  find "$d" -maxdepth 1 -type f \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' \
    -o -iname 'patents*' -o -iname 'notice*' -o -iname 'readme.ijg' -o -iname 'authors' \) \
    -exec cp {} "$OUT/licenses/$id/" \;
done
[[ -d "$SRC/glib/LICENSES" ]] && cp -R "$SRC/glib/LICENSES" "$OUT/licenses/glib/"
mkdir -p "$OUT/licenses/skcms" "$OUT/licenses/libyuv"
cp "$SRC/libjxl/third_party/skcms/LICENSE" "$OUT/licenses/skcms/"
yuv="$(find "$BLD/avif-tools" "$SRC/libavif/ext" -type f -path '*libyuv*' -name LICENSE 2>/dev/null | head -1)"
[[ -n "$yuv" ]] && cp "$yuv" "$OUT/licenses/libyuv/"
rmdir "$OUT"/licenses/* 2>/dev/null || true

jq '[.unix.from_source[]|{key:.id,value:.version}]+[.built_from_source[]|select(.id=="jpegli" or .id=="x265" or .id=="libde265" or .id=="libheif")|{key:.id,value:.commit}]|from_entries' \
  "$MANIFEST" >"$OUT/licenses/native-versions.json"

# ---- self-containment check -----------------------------------------------------------------

bad=0
for f in "$OUT"/bin/*; do
  if [[ $OS == mac ]]; then
    deps="$(otool -L "$f" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/|@rpath/)' || true)"
  else
    deps="$(env -u LD_LIBRARY_PATH ldd "$f" | grep 'not found' || true)"
  fi
  [[ -z "$deps" ]] || { echo "$(basename "$f") needs: $deps" >&2; bad=1; }
done
"$OUT/bin/heif-enc" --list-encoders 2>&1 | grep -q x265 || { echo "heif-enc has no x265" >&2; bad=1; }
"$OUT/bin/heif-dec" --list-decoders 2>&1 | grep -q libde265 || { echo "heif-dec has no libde265" >&2; bad=1; }
[[ $bad -eq 0 ]] || exit 1

rm -rf "$DIST"; mkdir -p "$DIST"
cp -R "$OUT/bin/." "$DIST/"; cp -R "$OUT/licenses" "$DIST/licenses"
echo "ready: $OUT"
echo "export DEP_JXL_LIB=$OUT/lib   # needed by cargo on this platform"
