# Web-hosting assessment (brief §12)

DetailOriented Pro is a desktop product. This note assesses the two ways a web-hosted variant
could exist. They are **separate deployment architectures**, not configuration switches on the
desktop build: serving the React UI from a web server does not make the Tauri shell, the Rust
workers, libvips, or the helper executables run in a browser.

## Option 1 — Browser-only (WASM)

What it would keep: pixels stay on the user's machine; no upload, retention or quota policy.

What it would need that the desktop app does not provide:

| Area                | Desktop today                                                                           | Browser-only requirement                                                                                                                                                                                                                                                                                                     |
| ------------------- | --------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codecs              | libvips DLL, MozJPEG/libwebp/lcms2 static, libjxl DLL, avifenc/cjpegli/heif-enc helpers | Separate Emscripten/wasm32 builds of every codec (libjxl, libavif+aom+dav1d, mozjpeg, jpegli, libwebp, libheif+x265+libde265, lcms2, oxipng/imagequant/resvg via `wasm32-unknown-unknown`); libvips has no maintained WASM build with all loaders (wasm-vips exists but with a reduced format set and its own license audit) |
| Workers/isolation   | OS processes with kill-on-timeout                                                       | Web Workers + SharedArrayBuffer (requires COOP/COEP headers); a hung WASM codec can only be terminated by `worker.terminate()`, losing all state                                                                                                                                                                             |
| Resource limits     | Process memory budget via sysinfo, disk temp budget                                     | WASM linear memory limits (typically 2–4 GB), no disk; large images need tiled processing entirely in memory                                                                                                                                                                                                                 |
| File access         | Native pickers, drag-drop paths, recursive folder scans, atomic replace, journals       | File System Access API (Chromium only; Safari/Firefox lack directory writes), no atomic replace semantics, no modification-time preservation, no journaling across sessions without IndexedDB                                                                                                                                |
| Colour/display      | Tagged sRGB preview via one lcms2 pipeline; OS/webview display conversion               | Same pipeline compiled to WASM; must validate canvas colour management per browser (`colorSpace: "display-p3"` support varies), and HDR canvases are experimental                                                                                                                                                            |
| Metrics             | libjxl `ssimulacra2`/`butteraugli_main` binaries                                        | WASM builds of those tools or the Rust ports, re-validated against the reference                                                                                                                                                                                                                                             |
| Packaging/licensing | MSI/DMG with notices                                                                    | Same GPL obligations apply to served WASM (corresponding source must be offered for each served build)                                                                                                                                                                                                                       |

Verdict: feasible for a **reduced** format set (JPEG/PNG/WebP/AVIF/JXL via WASM, no HEIC, no
libvips-dependent TIFF/PSD/RAW paths without wasm-vips), with several months of codec build
and validation work. The Rust domain crates (`do-types`, `do-raster`, pure-Rust codecs) would
port; `do-vips`, helper processes, `do-fs` and `do-scheduler` would not.

## Option 2 — Server engine

What it would keep: nearly all processing code (`do-worker` runs unchanged on Linux with the
same helpers), full format coverage including HEIC, exact previews computed server-side.

What it introduces:

- **Uploads and latency**: a 50 MB RAW or TIFF must be uploaded before any preview; interactive
  slider previews need debounced server round trips and tile streaming.
- **Retention and privacy**: images and metadata (GPS, serial numbers) leave the user's machine;
  requires an explicit retention policy, encryption at rest, deletion guarantees, and a privacy
  notice — none of which the desktop product needs.
- **Compute and quotas**: AVIF/JXL/HEIC encodes at high effort take seconds of CPU per image;
  per-user quotas, queueing and cost accounting become product features.
- **Job isolation**: per-request containers or sandboxes (the desktop worker boundary is not an
  OS sandbox and is not enough for multi-tenant use), plus limits against decompression bombs
  from untrusted uploads.
- **Operations**: monitoring, updates of codec binaries, storage lifecycle, abuse handling.
- **Licensing**: GPL-3 does not require offering source for server-side use (no AGPL clause was
  chosen), but bundled LGPL/GPL components still need their notices; HEVC patent exposure for a
  hosted encoder differs from personal desktop use and needs separate legal review.

Verdict: technically the shortest path to "the same engine in a browser", but it changes the
product's promise (offline, local, private). If pursued, the `do-worker` protocol is already a
process boundary that could sit behind an HTTP/queue front end; the UI would need an alternative
`IpcClient` implementation (the frontend already isolates IPC behind that interface).

## Recommendation

Ship the desktop product. Revisit Option 1 only for a "quick web compressor" with a JPEG/PNG/
WebP/AVIF/JXL subset; treat Option 2 as a different product with its own privacy posture.
