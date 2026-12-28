//! Tauri codegen, plus the delay-load flags the bundled libjxl needs.
//!
//! `jpegxl-sys` links the import libraries `jxl.lib` / `jxl_threads.lib`, which name
//! `libjxl.dll` and `libjxl_threads.dll`. Those DLLs ship inside the application's own
//! `native/` resource directory, never on `PATH`, so the imports are **delay-loaded**:
//! nothing is resolved until the first libjxl call, by which time
//! `do_codecs::context::ensure_native_loaded` has registered the bundle directory and
//! pre-loaded them by absolute path.
//!
//! Cargo applies a build script's `rustc-link-arg` only to its own package's link steps,
//! so the flags `do-codecs`' build script emits do not reach this binary and have to be
//! repeated here (see `docs/dev/handoffs.md` § "A — codecs" and ADR 0004 § Decision 2).
//! Without them the app fails with `STATUS_DLL_NOT_FOUND` **before `main`** — a start-up
//! crash with no diagnostics rather than an engine that reports itself unavailable.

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
    tauri_build::build()
}
