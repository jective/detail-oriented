# Resource limits and hardening

Workers enforce these limits **before** allocating decode buffers. Exceeding one fails the item
with error code `limit_exceeded` and an explanation; the app never crashes on oversized or
malformed input. Defaults are defined in `do_types::capability::ResourceLimits` and shown in
About › Codec Capabilities.

| Limit                                               | Default   | Applies to                                                              |
| --------------------------------------------------- | --------- | ----------------------------------------------------------------------- |
| Maximum width or height                             | 65 500 px | every decoder (also the JPEG/TIFF format ceiling)                       |
| Maximum decoded samples (w × h × channels × frames) | 4 × 10⁹   | every decoder; approximates 4 GB of 8-bit or 8 GB of 16-bit data        |
| Maximum embedded metadata                           | 64 MiB    | EXIF/XMP/ICC/native chunks read from an input                           |
| Maximum frames or pages                             | 10 000    | GIF, APNG, WebP, JXL, TIFF, HEIF sequences                              |
| Maximum SVG nesting / `use` recursion               | 32        | resvg tree building                                                     |
| Maximum decompressed bytes from one stream          | 8 GiB     | zlib/brotli/LZW streams inside PNG, TIFF, JXL containers, SVGZ          |
| Maximum temporary disk per job                      | 32 GiB    | scratch artifacts (previews, exact encodes, verification decodes)       |
| Maximum wall-clock per worker request               | 3 600 s   | any single decode/encode/preview; the worker is terminated afterwards   |
| Worker memory budget (soft)                         | 4 GiB     | scheduler admission; oversized jobs are queued or reported, not started |

## Other hardening

- **SVG**: no network access, no external file references (`href` to `http(s):`/`file:` is
  rejected and reported), fonts limited to bundled/system fonts, scripts and foreignObject are
  never executed (resvg does not implement them), XML entity expansion is bounded.
- **Path handling**: only handles to files/folders the user picked or dropped are accepted;
  traversal, symlinks (unless enabled), reserved Windows names and output-inside-scan-root
  recursion are rejected at preflight (`docs/user/preflight.md`).
- **Worker isolation**: codec crashes are contained to a worker process; this is a
  reliability boundary, not an OS sandbox (ADR 0001).
- **Helper processes**: spawned by absolute path with argument arrays; never through a shell.
- **Telemetry**: none. Logs stay local, are size-bounded, and never contain image data or
  personal metadata values.
