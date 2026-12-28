# ADR 0003 — IPC schema and pixel transport

**Status:** accepted (2026-09-07)

## Decisions

1. **Rust types are the schema.** Every IPC payload is a `do-types` struct/enum deriving
   `serde` and `ts_rs::TS`. `cargo test -p do-types` regenerates `src/bindings/*.ts`. A
   frontend test asserts that `src/ipc/commands.ts` lists exactly the commands registered
   in `src-tauri/src/commands/mod.rs::COMMAND_NAMES`.
2. **Per-codec tagged parameters.** `EncodeParams` is `#[serde(tag = "format")]` with one
   struct per destination; unrelated settings never share a bag. Switching formats goes
   through `do-pipeline::migrate_params` which reports what could and could not carry over.
3. **Opaque handles.** The webview never sees file paths. Sources and output roots are
   registered by the backend after native pickers or drag-drop and referred to by random
   handles. Custom Rust commands re-validate every handle; plugin scopes are not relied on.
4. **Pixel transport.** Workers write raw sample buffers / encoded artifacts into a per-session
   scratch directory. The main process maps them to opaque artifact handles served through
   the `do-artifact://` custom URI scheme with `Content-Type` and immutable caching. No
   base64 pixel buffers in JSON. The frontend detects `OffscreenCanvas` and falls back to a
   main-thread `<canvas>` path.
5. **Events.** Progress is emitted as `ProgressEvent { job_id, item_id, seq, stage, progress }`
   over Tauri events; `job_status` returns a snapshot with `last_seq` so the UI reconciles
   after reconnect. Stages: queued · inspecting · decoding · processing · encoding ·
   verifying · writing · complete · canceled · failed · skipped.
6. **Errors.** All fallible commands return `Result<T, DoError>` with stable `ErrorCode`s.
