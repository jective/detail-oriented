//! Delay-load the bundled libjxl imports on MSVC.
//!
//! `do-pipeline` links `do-codecs`, which links `jpegxl-sys`, whose import libraries name
//! `libjxl.dll` / `libjxl_threads.dll` in `native/win-x64/bin`. Cargo applies a build
//! script's `rustc-link-arg` only to its own package's link steps, so this crate's test
//! binary needs the same three flags `crates/do-codecs/build.rs` sets — otherwise it
//! fails with `STATUS_DLL_NOT_FOUND` before `main` unless the bundle happens to be on
//! `PATH`. See `docs/dev/handoffs.md` § "A — codecs" and ADR 0004 § Decision 2.
//!
//! This became necessary the moment `provider::DoCodecsProvider` started calling
//! `do_codecs::registry`: before that the linker had no reason to pull the libjxl paths
//! into this test binary at all.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("TARGET")
        .unwrap_or_default()
        .contains("windows-msvc")
    {
        for arg in [
            "/DELAYLOAD:libjxl.dll",
            "/DELAYLOAD:libjxl_threads.dll",
            "delayimp.lib",
        ] {
            println!("cargo::rustc-link-arg={arg}");
        }
    }
}
