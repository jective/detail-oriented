//! Delay-load the bundled libjxl for this package's own link steps (its tests).
//!
//! This crate links `do-codecs`, which links `jxl.lib`/`jxl_threads.lib`. Cargo applies a
//! build script's `rustc-link-arg` only to the package that emits it, so the flags from
//! `do-codecs/build.rs` do not reach this test binary and have to be repeated. See
//! `crates/do-codecs/README.md` and ADR 0004.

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
