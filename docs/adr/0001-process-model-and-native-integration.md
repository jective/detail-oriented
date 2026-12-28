# ADR 0001 — Process model and native integration

**Status:** accepted (2026-09-07)

## Context

The app must decode and encode with several native libraries (libvips, libjxl, MozJPEG,
libwebp, LittleCMS2, libavif/aom/dav1d, libheif/x265) that are crash-prone on malformed
input, embed multiple libjpeg-compatible implementations, and use their own thread pools.
The development machine is Windows 11 with the MSVC toolchain and Rust 1.96; there is no
cmake, ninja, meson, nasm or vcpkg. End users must not install anything besides the app.

## Decision

1. **Three process tiers.**
   - _Main process_ (Tauri 2, Rust): UI host, IPC, scheduler, file safety, persistence.
     It never links a native codec.
   - _`do-worker` processes_ (Rust): one request at a time each; link the in-process
     engines (MozJPEG static, libwebp static, LittleCMS2 static, OxiPNG, imagequant,
     resvg, png/gif/tiff/image crates, jxl-oxide) and load **libvips** and **libjxl** at
     runtime from the bundled `native/` directory.
   - _Managed helper executables_: `avifenc`/`avifdec` (libavif 1.4.2 with aom 3.14.1 +
     dav1d 1.5.3), `ssimulacra2` and `butteraugli_main` (libjxl 0.12.0 tools), `cjpegli`/
     `djpegli` (built from google/jpegli), and the HEIC helper (libheif + x265 + libde265,
     built from source). Spawned only by `do-worker` with exact paths and argument arrays.

2. **libvips via a hand-written adapter (`do-vips`), not the `libvips` crate.** The crate's
   bindgen output assumes Linux C type sizes and fails to compile on MSVC (283 errors).
   `do-vips` uses `libloading` to open `libvips-42.dll`/`libvips.42.dylib` plus GLib/GObject
   and calls the generic GObject operation API (`vips_operation_new`, `g_object_set_property`,
   `vips_object_set_from_string`, `vips_cache_operation_build`, `g_object_get_property`).
   That is ~40 symbols, no C variadics, and every operation/option is spelled by name and
   type-checked by libvips itself. Runtime loading also lets the capability probe report
   "libvips unavailable" instead of failing process start.

3. **libjxl via `jpegxl-rs` linked to the bundle's `libjxl.dll` import library.** The bundle
   ships libjxl 0.12.0 and `jpegxl-sys 0.13.0+libjxl-0.12.0` targets exactly that version.
   This gives in-process JPEG reconstruction (`JxlEncoderAddJPEGFrame` /
   `JxlDecoderSetJPEGBuffer`) which libvips does not expose.

4. **Symbol isolation.** On Windows and macOS, dynamic libraries have per-module symbol
   namespaces, so MozJPEG statically linked into `do-worker` does not collide with the
   mozjpeg-built `libjpeg-62.dll` used by libvips or with libjxl's internal libjpeg-turbo.
   Jpegli exports the same `jpeg_*` ABI as libjpeg62, so it runs only as a helper process.

5. **Security boundary statement.** Worker isolation protects the UI from crashes and lets
   the scheduler enforce memory/time limits by killing processes. It is _not_ an OS sandbox:
   workers run with the user's privileges. Path authorisation happens in the main process;
   workers only receive paths the main process already validated.

## Consequences

- One request at a time per worker keeps libvips single-client per process; libvips' own
  thread pool (`VIPS_CONCURRENCY`) is the only parallelism inside a worker, and the
  scheduler sizes worker count × concurrency against CPU/memory budgets (ADR 0004).
- Pixel data crosses process boundaries through scratch-directory files, not JSON.
- macOS packaging requires building the same helper set for arm64 and x86_64; the CI recipe
  exists but is **untested** in this environment (see docs/dev/native-deps.md).
