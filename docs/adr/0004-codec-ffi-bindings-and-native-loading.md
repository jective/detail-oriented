# ADR 0004 — Codec FFI bindings, native library loading, and the JPEG↔JXL reconstruction path

- Status: accepted
- Date: 2026-09-08
- Workstream: A (codecs)
- Supersedes: nothing. Extends ADR 0001 (process model and native integration) and
  ADR 0002 (dependency and license plan).

## Context

`do-codecs` reaches four native libraries in four different ways, and each way turned out
to have a sharp edge that had to be decided rather than papered over.

1. **MozJPEG** is statically linked through `mozjpeg-sys`. The safe `mozjpeg` 0.10 wrapper
   gives no access to `cinfo`.
2. **libwebp** is statically linked through `libwebp-sys`.
3. **libjxl** is _dynamically_ linked through `jpegxl-sys`, against the copy shipped inside
   the prebuilt libvips bundle (`native/win-x64/bin/libjxl.dll`, import library
   `native/win-x64/lib/jxl.lib`).
4. **libvips**, **libavif tools**, **Jpegli** and **libheif** are reached at runtime — the
   first through `do-vips`' `libloading` adapter, the rest as managed helper processes.

## Decision 1 — drive `mozjpeg-sys` directly rather than the safe wrapper

The `MozjpegOptions` contract in `do-types` advertises trellis quantisation
(`JBOOLEAN_TRELLIS_QUANT`, `_DC`, `_EOB_OPT`), the base quantisation-table index
(`JINT_BASE_QUANT_TBL_IDX`), the DC scan optimisation mode (`JINT_DC_SCAN_OPT_MODE`),
restart intervals, smoothing and per-component quality. None of these are reachable through
`mozjpeg` 0.10, which keeps `cinfo` private. The brief forbids decorative controls, so
either the settings go or the `-sys` crate is used directly. **All MozJPEG `unsafe` is
confined to `crates/do-codecs/src/ffi_mozjpeg.rs`**, every block carries a `// SAFETY:`
comment, `error_exit` is replaced by a panicking hook (so libjpeg can never call `exit()`),
and every entry point wraps its work in `catch_unwind`.

Three consequences of that decision were only discovered by testing, and are recorded here
because they are easy to reintroduce:

- **`jpeg_set_defaults` overwrites the extension parameters.** MozJPEG's
  `jpeg_set_defaults` assigns `master->quant_tbl_master_idx` (3 for the MAX_COMPRESSION
  profile) and `master->dc_scan_opt_mode` (0) unconditionally. `jpeg_c_set_int_param` must
  therefore be called **after** `jpeg_set_defaults` and before `jpeg_set_quality`, which is
  what actually materialises the tables. Setting them first is silently ineffective — all
  nine base tables produced byte-identical output.

- **`mozjpeg_sys::jpeg_transform_info` does not match the C struct.** mozjpeg-sys 2.2.3
  omits the four `drop_*` fields (`drop_ptr`, `drop_coef_arrays`, `drop_width`,
  `drop_height`) that the vendored `transupp.h` declares. The Rust struct is 96 bytes where
  the compiled C code writes 120, so `jtransform_request_workspace` corrupts the caller's
  stack and every field from `num_components` onward is read from the wrong offset. The
  module therefore declares its **own** `#[repr(C)] TransformInfo` matching the vendored
  header and casts to the sys type only at the FFI boundary. It also declares
  `jtransform_perfect_transform`, which is compiled into the static library but not bound by
  the crate, so the "is this rotation exact?" answer comes from the engine rather than from
  a re-implementation of its rule. (`jpeg_transform_info::perfect` is an _input_ flag —
  "fail if partial MCUs are needed" — not an output, which is a second easy mistake.)

- **Warning counting and marker stripping.** libjpeg reports a truncated or corrupt entropy
  stream as a _warning_ while substituting grey blocks; the count lives in
  `jpeg_error_mgr::num_warnings`, which the library's own `emit_message` maintains. Our
  silent `emit_message` replacement must keep incrementing it, and `transform` promotes any
  warning to `MalformedInput` — a "lossless" transform must not invent the missing blocks.
  Separately, `jcopy_markers_execute` copies _everything that was saved_ regardless of the
  option it is handed (transupp.c says so in a comment), so stripping is implemented by not
  registering the markers with `jcopy_markers_setup` in the first place, and by skipping the
  copy step entirely.

Also: `jpeg_copy_critical_parameters` calls `jpeg_set_defaults`, which under MozJPEG's
default profile installs a progressive scan script sized for the _source's_ component
count. Left in place it makes every transformed baseline file progressive, and it crashes
outright ("Bogus virtual array access") when `force_grayscale` reduces the image to one
component. The transform clears the script and rebuilds it after
`jtransform_adjust_parameters`, defaulting to the source's own progressive-ness.

## Decision 2 — drive `jpegxl-sys` directly, and delay-load the DLL

The `JxlParams` contract needs `JxlEncoderSetICCProfile`, `JxlEncoderSetExtraChannelDistance`,
`JxlBasicInfo::alpha_premultiplied` and animation frames on decode. `jpegxl-rs` 0.15 reaches
none of them and keeps its raw `*mut JxlEncoder` private, so the four cannot be mixed in.
All libjxl `unsafe` lives in `crates/do-codecs/src/ffi_jxl.rs`.

Because `jxl.lib` is an _import_ library, the Windows loader resolves `libjxl.dll` **before
any Rust code runs**. The only ways to satisfy it are to put `native/win-x64/bin` on `PATH`
— which a shipped application must not depend on, and which no test runner does — or to
delay the import. We delay it:

- `crates/do-codecs/build.rs` emits `/DELAYLOAD:libjxl.dll`,
  `/DELAYLOAD:libjxl_threads.dll` and `delayimp.lib` on `*-windows-msvc`.
- `do_codecs::context::ensure_native_loaded(bin_dir)` registers the bundle directory with
  `SetDefaultDllDirectories` + `AddDllDirectory` (which also removes the current directory
  and `PATH` from the search order — the documented anti-DLL-planting measure) and
  pre-loads both libraries by absolute path. Every libjxl entry point calls it first.
- The Win32 calls themselves live in `do-vips`
  (`register_native_dll_directory` / `preload_native_library`), because that crate is
  already the sanctioned home for loader `unsafe`.

Cargo applies a build script's `rustc-link-arg` only to its own package's link steps, so
**every binary crate that links `do-codecs` must repeat those three flags in its own build
script.** That obligation is written down in `docs/dev/handoffs.md` under "A — codecs".

## Decision 3 — reversible JPEG↔JXL goes through the `cjxl`/`djxl` helpers

The libjxl shipped inside the libvips bundle is built **without JPEG transcoding**.
Measured, not assumed: `JxlEncoderAddJPEGFrame` returns `JXL_ENC_ERR_JBRD` for every input
(including a fresh MozJPEG baseline file and the project's own fixtures), with or without a
container, a parallel runner, a codestream level, or the `JPEG_KEEP_*` frame settings; with
`JxlEncoderStoreJPEGMetadata(false)` the very same call succeeds, so the JPEG parsing is
fine and only the `jbrd` encoder is missing. The decoder likewise returns no reconstruction
data for a JXL that `djxl` reconstructs perfectly.

The bundle's `cjxl.exe` and `djxl.exe` are statically linked (they import nothing but
`KERNEL32.dll`) and do support it: `cjxl in.jpg out.jxl` followed by `djxl out.jxl back.jpg`
reproduces the source byte for byte.

Therefore:

- `ffi_jxl::supports_jpeg_reconstruction()` **probes the loaded library at runtime** by
  handing it a freshly encoded 8×8 baseline JPEG, and caches the answer. Nothing is
  hard-coded.
- `JxlMode::JpegReconstruction` is implemented through the `cjxl` helper, and recovering the
  original JPEG from a `jbrd`-carrying JXL through `djxl`, both via
  `do_codecs::helper::run` with argument arrays.
- If a future bundle ships a libjxl with transcoding compiled in, the probe flips and the
  in-process path is preferred automatically.

The macOS and Linux builds compile libjxl with transcoding, so they take the in-process path.

The alternative — building libjxl from source with `JPEGXL_ENABLE_TRANSCODE_JPEG=ON` — is
left to workstream E; it would remove a process launch per file but needs a full C++
toolchain in CI, which ADR 0002 deliberately avoided for this dependency.

## Decision 4 — `png` 0.18 metadata is read with `read_info`, not `read_header_info`

In `png` 0.18 `Decoder::read_header_info` stops at `IHDR`; its own documentation says most
metadata is not read until `read_info`. Every ancillary chunk the app reports (`iCCP`,
`eXIf`, `pHYs`, `acTL`, `PLTE`, `tRNS`, `cICP`, text) sits after `IHDR`, so
`png_io::read_header` takes the geometry from `read_header_info` — which is where the
dimension limit is enforced, before anything larger is touched — and the chunk data from
`read_info`, which stops at the first `IDAT` and still allocates no pixel buffer.

## Consequences

- Two hand-maintained FFI declarations (`TransformInfo`, `jtransform_perfect_transform`)
  are pinned to `mozjpeg-sys` 2.2.3's vendored sources. The dependency is pinned with `=`;
  a version bump must re-check `transupp.h`.
- JPEG XL reversible transcoding costs one process launch per file and is unavailable if
  the helper is missing — reported as a **gated** capability naming that constraint, not as
  a silent fallback to a lossy re-encode.
- Windows binaries carry a small delay-load stub and must opt in per crate.
