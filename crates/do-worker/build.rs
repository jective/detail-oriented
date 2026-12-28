//! Link-time wiring for the worker binary.
//!
//! `jpegxl-sys` links the import libraries `jxl.lib` / `jxl_threads.lib`, which name
//! `libjxl.dll` and `libjxl_threads.dll`. Those DLLs live in the bundled native directory,
//! not on `PATH`, so the imports are **delay-loaded**: nothing is resolved until the first
//! libjxl call, by which time `do_codecs::context::ensure_native_loaded` has registered
//! the bundle directory and pre-loaded them.
//!
//! Cargo applies a build script's `rustc-link-arg` only to its own package's link steps,
//! so the flags `do-codecs`' build script emits do not reach this binary. They have to be
//! repeated here (see `docs/dev/handoffs.md` § A — "Native DLL loading"). Without them the
//! process fails with `STATUS_DLL_NOT_FOUND` **before `main`**, which is a start-up crash
//! with no diagnostics rather than an engine that reports itself unavailable.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        for arg in [
            "/DELAYLOAD:libjxl.dll",
            "/DELAYLOAD:libjxl_threads.dll",
            "delayimp.lib",
        ] {
            println!("cargo::rustc-link-arg={arg}");
        }
    }
    // macOS and Linux have no delay-load: the loader must find libjxl through an rpath.
    // These are the installed layouts; `.cargo/config.toml` adds the development ones.
    if target.contains("apple-darwin") {
        println!("cargo::rustc-link-arg=-Wl,-rpath,@executable_path/../Resources/native");
    } else if target.contains("linux") {
        println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/DetailOriented Pro/native");
    }
}
