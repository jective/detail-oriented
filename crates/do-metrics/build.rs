//! Delay-load flags for the bundled libjxl imports on MSVC.
//!
//! `do-metrics` deliberately does **not** depend on `do-codecs` (ADR 0007 § 1: a metric
//! needs a path, an argument array and a timeout, not the whole codec stack), so nothing in
//! this crate links `jpegxl-sys` and these flags currently match no import at all. They are
//! kept for the same reason `src-tauri/build.rs` keeps them: insurance for the first time
//! anything here links a crate that does, because Cargo applies a build script's
//! `rustc-link-arg` only to its own package's link steps and the failure mode without them
//! is `STATUS_DLL_NOT_FOUND` **before `main`** — a start-up crash with no diagnostics rather
//! than an engine that reports itself unavailable. See `docs/dev/handoffs.md` § "A — codecs"
//! and ADR 0004 § Decision 2.
//!
//! (Until integration pass I1 this comment claimed the crate links `do-codecs`. It does not,
//! and the Cargo.toml says so in as many words.)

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
