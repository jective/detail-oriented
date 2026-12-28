# Contributing

Bug reports and pull requests are welcome.

**Reporting a bug:** open an issue with your operating system, the app version (bottom right of
the window), what you did and what happened. If one image triggers it, attach the image only if
you are happy for it to be public.

**Security problems:** please do not open an issue; see [SECURITY.md](SECURITY.md).

**Changing the code:**

1. Set up a build with [docs/dev/building.md](docs/dev/building.md).
2. For anything larger than a fix, open an issue first so we can agree on the approach.
3. Add a test that fails without your change.
4. Run the checks listed in the build guide, then open a pull request against `main`.

A few rules the code relies on:

- Never report something that was not measured: no estimated sizes shown as exact, no "lossless"
  without a verified round trip.
- Settings map to real encoder parameters. Document new ones in
  [parameter-mappings.md](docs/user/parameter-mappings.md).
- `unsafe` stays in the FFI modules, with a `// SAFETY:` comment.
- The TypeScript types in `src/bindings/` are generated from `crates/do-types`; run
  `cargo test -p do-types` instead of editing them.
- New dependencies must be GPL-3.0-compatible. `cargo deny check` and
  `scripts/licenses/gen-notices.ps1` enforce this.

The code is laid out as a Tauri app (`src-tauri/`, `src/`) that runs a separate worker process
(`crates/do-worker`); [docs/adr](docs/adr) explains the main design decisions.

Contributions are accepted under the project's licence, GPL-3.0-or-later.
