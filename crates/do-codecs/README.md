# do-codecs

Codec adapters for DetailOriented Pro. One module per format family, all behind the
`Decoder`/`Encoder` traits in [`src/api.rs`](src/api.rs), selected through
[`src/registry.rs`](src/registry.rs).

## Native library loading (Windows)

`jpegxl-sys` links `jxl.lib` / `jxl_threads.lib`, the import libraries for `libjxl.dll` and
`libjxl_threads.dll` in `native/win-x64/bin`. Ordinary imports are resolved by the Windows
loader **before `main` runs**, which would make the application depend on `PATH` — it must
not. So those two imports are **delay-loaded**:

- [`build.rs`](build.rs) emits `/DELAYLOAD:libjxl.dll`, `/DELAYLOAD:libjxl_threads.dll` and
  `delayimp.lib` on `*-windows-msvc`.
- `context::ensure_native_loaded(bin_dir)` registers `bin_dir` with `SetDefaultDllDirectories`
  - `AddDllDirectory` and pre-loads both DLLs by absolute path. Registering the directory
    also removes the current directory and `PATH` from the search order, which is the
    documented mitigation against DLL planting.
- Every libjxl entry point calls `ensure_native_discovered()` (which resolves
  `DO_NATIVE_DIR`) first, so tests and tools need no environment setup:
  `cargo test -p do-codecs` works with a clean `PATH`.

**Cargo applies a build script's `rustc-link-arg` only to its own package's link steps.**
A binary crate that links `do-codecs` — `do-worker`, the Tauri app — must repeat the three
flags in its own `build.rs`, and should call `ensure_native_loaded` with its bundle path
during start-up. See `docs/dev/handoffs.md` under "A — codecs".

libvips, in contrast, is loaded at runtime by `do-vips` through `libloading`, and the
helper executables (`avifenc`, `avifdec`, `cjpegli`, `djpegli`, `cjxl`, `djxl`, `heif-enc`,
`heif-dec`) are launched by `helper::run` with argument arrays — never a shell string.

## Where `unsafe` lives

Only in `ffi_mozjpeg.rs`, `ffi_jxl.rs` and `ffi_webp.rs`, and every block carries a
`// SAFETY:` comment naming the invariant. The adapter modules and the registry are safe
Rust. See [ADR 0004](../../docs/adr/0004-codec-ffi-bindings-and-native-loading.md) for the
binding-level decisions, including two `mozjpeg-sys` declarations that this crate corrects
locally and the reason JPEG↔JXL reconstruction runs through the `cjxl`/`djxl` helpers.

## Contracts

Each `decode_*` / `encode_*` module documents its own contract — decode, encode, bit depth,
alpha, animation, pages, layers, metadata, colour — in its module docs, and the same
statements are published at runtime by `do-capabilities` as a
`do_types::capability::CapabilityRegistry`. The two must agree; `docs/user/capability-matrix.md`
is generated from the runtime probe, not written by hand.
