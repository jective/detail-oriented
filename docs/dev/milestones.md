# Internal milestones and ownership

Status legend: ☐ not started · ◐ in progress · ☑ done (with evidence link) · ✗ blocked (reason)

| #   | Milestone                                             | Status      | Evidence                                                                                                                                                                                                                                                                                     |
| --- | ----------------------------------------------------- | ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | Validated dependency/license plan                     | ☑           | ADR 0002, third_party/native-manifest.json, fetch-native.ps1 run log                                                                                                                                                                                                                         |
| 2   | Running desktop app with one exact encode/decode path | ☑           | [`docs/dev/running.md`](running.md) — the window opens against the real backend, `--smoke` exits 0 with 16 probed engines, and a JPEG fixture goes add → inspect → exact preview → export at 286 269 → 149 554 B (−47.8 %) through the app's own IPC; screenshots in `docs/dev/screenshots/` |
| 3   | Core codecs and capability registry                   | ☑           | `do-codecs` 508 + `do-capabilities` 25 + `do-vips` 6 tests, 0 ignored; `docs/dev/codec-evidence.md`; HEIC and Jpegli available via from-source helpers                                                                                                                                       |
| 4   | Color/geometry/metadata                               | ☑           | `cargo test -p do-color -p do-metadata -p do-pipeline`: 59 + 49 + 66 passed; ADR 0005; docs/user/{lossless-definitions,color-and-hdr,metadata-policies}.md                                                                                                                                   |
| 5   | Trustworthy previews and metrics                      | ☑ (backend) | exact/approx preview + cache-key parity (`do-pipeline` 72 + 6 e2e passed); SSIMULACRA2/Butteraugli/PSNR + maps (`do-metrics` 94 passed); target search with real encoders (6 e2e); UI wiring verified only against FakeIpc so far                                                            |
| 6   | Complete batch safety                                 | ☑           | `do-fs` 56, `do-scheduler` 75, `do-presets` 45, `do-worker` 16, `detail-oriented` 75 tests; 8-item real-codec batch, cancel and only-keep-smaller measured (`docs/dev/benchmarks.md`); ADR 0008/0009                                                                                         |
| 7   | Polished interaction and accessibility                | ☑ (Windows) | frontend 162 vitest incl. axe-core 0 violations; driven inside the real Tauri window with screenshots (`docs/dev/frontend.md` § Verified inside Tauri); redesign + copy budget applied 2026-09-08 (`docs/design/IDENTITY.md`)                                                                |
| 8   | Optional expanded capabilities                        | ☑ (partial) | HEIC (x265 8/10/12-bit, libde265) and Jpegli helpers built and tested; EXR/JP2 decode via libvips with documented precision limits (`codec-evidence.md`); camera RAW recorded as excluded                                                                                                    |
| 9   | Platform packaging and acceptance checks              | ◐           | Windows MSI + NSIS built 2026-09-08 and the installed layout passes `--smoke` on a System32-only PATH (STATUS § 3); CI never executed; macOS untested at the time; see [STATUS.md](STATUS.md)                                                                                                |

## Crate ownership (parallel workstreams)

| Crate / area                                                  | Workstream                                         |
| ------------------------------------------------------------- | -------------------------------------------------- |
| `do-vips`, `do-codecs`, `do-capabilities`                     | A — codecs                                         |
| `do-color`, `do-pipeline`, `do-metadata`                      | B — colour/geometry/metadata                       |
| `do-fs`, `do-scheduler`, `do-worker`, `src-tauri` commands    | C — batch engine & IPC                             |
| `src/` (React)                                                | D — frontend                                       |
| `scripts/native`, `native/`, `third_party/`, `.github/`, docs | E — native helper builds, licensing, CI, packaging |
| `do-metrics`, preview exactness, optimize-to-target           | F — after A/B land                                 |
| `fixtures/`, `tests/`                                         | G — corpus & acceptance                            |

## Conventions

- No `unsafe` outside `do-vips`, `do-codecs/src/ffi_*.rs`, and `do-color/src/lcms.rs`; each
  unsafe block has a `// SAFETY:` comment naming the invariant.
- Test doubles are named `Fake*` and live under `#[cfg(test)]` or `tests/support`.
- Every public error path returns `DoError` with a stable `ErrorCode`.
- Native helper invocations go through `do_codecs::helper::run(HelperSpec)` only.
