//! DetailOriented Pro — Tauri application shell.
//!
//! This process owns the window, the queue, the authorisation boundary and the batch
//! engine. It **never decodes or encodes an image**: every codec call happens in a
//! `do-worker` child process managed by `do-scheduler`.
//!
//! # Security posture (stated plainly)
//!
//! Worker isolation is a **fault boundary, not an OS sandbox**. A worker runs with the same
//! user privileges as the app; what the separation buys is that a codec crash, hang or
//! runaway allocation costs one image instead of the session, and that the app can
//! terminate a worker it no longer trusts. The parts that *are* enforced:
//!
//! * The webview receives opaque handles, never paths (see [`state`]).
//! * Workers are spawned with an exact executable path and an argument array — no shell.
//! * A worker only ever receives paths the app already authorised, and writes only inside
//!   the session scratch directory.
//! * The webview's own capability set is minimal: core plus the dialog plugin. There is no
//!   `fs`, `shell` or `http` plugin exposed to the page.
//! * No telemetry, no network access, no update check.

pub mod artifact;
pub mod commands;
pub mod events;
pub mod paths;
pub mod scan;
pub mod state;
pub mod target;

use do_types::error::DoError;
use state::AppState;
use std::sync::Arc;
use tauri::Manager;

/// Build the application state during `setup`.
fn build_state(app: &tauri::AppHandle) -> Result<AppState, DoError> {
    let session = state::new_handle();
    let paths = paths::AppPaths::resolve(app, &session)?;
    tracing::info!(
        worker = %paths.worker_exe.display(),
        native = %paths.native_dir.display(),
        scratch = %paths.scratch_dir.display(),
        dev_overrides = paths.using_dev_overrides,
        "resolved application paths"
    );
    if paths.using_dev_overrides {
        tracing::warn!(
            "the worker or native runtime was found through a development environment \
             override, not beside the executable; an installed build must not do this"
        );
    }

    // Scratch left by sessions that are no longer running is removed before anything is
    // written, so a machine that crashed mid-batch does not accumulate preview buffers.
    let swept = paths.sweep_old_sessions();
    if swept > 0 {
        tracing::info!(swept, "removed scratch directories from previous sessions");
    }

    let settings = state::load_settings(&paths.settings_file());

    let mut cfg = do_scheduler::SchedulerConfig::new(
        paths.worker_exe.clone(),
        paths.scratch_dir.clone(),
        paths.native_dir.clone(),
    );
    cfg.journal_path = Some(paths.journal_file());
    cfg.app_version = env!("CARGO_PKG_VERSION").to_string();
    cfg.worker_env = paths.worker_env();

    let events = Arc::new(events::TauriEvents::new(app.clone()));
    let scheduler = Arc::new(do_scheduler::Scheduler::start(cfg, events)?);
    if scheduler.journal_is_memory_only() {
        tracing::warn!(
            "the batch history could not be opened; batches in this session cannot be \
             resumed after a restart"
        );
    }
    tracing::info!(plan = %scheduler.plan().describe(), "scheduler ready");

    let presets = do_presets::store::PresetStore::open(&paths.data_dir)?;
    let projects = do_presets::projects::ProjectStore::open(&paths.data_dir)?;
    let artifacts = state::ArtifactRegistry::new(paths.scratch_dir.clone());

    Ok(AppState {
        app: app.clone(),
        paths,
        registry: parking_lot::RwLock::new(state::PathRegistry::new()),
        artifacts: parking_lot::RwLock::new(artifacts),
        queue: parking_lot::RwLock::new(state::Queue::default()),
        scans: parking_lot::RwLock::new(state::ScanRegistry::default()),
        scheduler,
        presets,
        projects,
        settings: parking_lot::RwLock::new(settings),
        capabilities: parking_lot::RwLock::new(None),
        open_project: parking_lot::Mutex::new(None),
        event_seq: std::sync::atomic::AtomicU64::new(0),
        interactive: parking_lot::Mutex::new(Default::default()),
        searches: parking_lot::Mutex::new(Default::default()),
        previews: parking_lot::Mutex::new(Default::default()),
    })
}

/// The `--smoke` command-line flag.
///
/// Asked for by workstream E for the clean-machine CI job: the installer is run on a
/// machine with nothing but the OS, the app is launched with this flag, and the exit code
/// says whether the *installed* application can actually open a window and probe its own
/// engines. Without it the job would have to decide "did it work?" from a screenshot.
pub const SMOKE_FLAG: &str = "--smoke";

/// Exit code when `--smoke` could not get a capability registry.
const SMOKE_FAILED: i32 = 70; // EX_SOFTWARE

/// True when this process was asked to run the start-up smoke check.
fn smoke_requested() -> bool {
    std::env::args().skip(1).any(|a| a == SMOKE_FLAG)
}

/// Run the smoke check and terminate the process with its verdict.
///
/// What it asserts, in order: the window exists and is visible; a `do-worker` can be
/// spawned, handshakes, and answers a `Probe`; and the registry it returns names at least
/// one available engine. An empty registry is a **failure**, because a build that reports
/// no engines is exactly the packaging mistake this check exists to catch — it would
/// otherwise open a window that cannot process a single file.
fn run_smoke_check(app: tauri::AppHandle) {
    std::thread::Builder::new()
        .name("do-smoke".into())
        .spawn(move || {
            let verdict = (|| -> Result<usize, String> {
                // `setup` runs before the window is mapped, so give it a bounded moment to
                // appear rather than racing it. Ten seconds is generous for a local
                // window and short enough that a hung launch still fails the CI job.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let visible = loop {
                    let shown = app
                        .get_webview_window("main")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    if shown || std::time::Instant::now() >= deadline {
                        break shown;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                };
                if !visible {
                    return Err("the main window did not become visible".to_string());
                }
                let state = app
                    .try_state::<AppState>()
                    .ok_or_else(|| "the application state was not initialised".to_string())?;
                let response = state
                    .scheduler
                    .request_now(do_protocol::Request::Probe)
                    .map_err(|e| format!("the capability probe failed: {e}"))?;
                let registry_json = match response {
                    do_protocol::Response::Capabilities { registry_json } => registry_json,
                    do_protocol::Response::Error(e) => {
                        return Err(format!("the worker refused the probe: {e}"))
                    }
                    other => return Err(format!("the worker answered the probe with {other:?}")),
                };
                let registry: do_types::capability::CapabilityRegistry =
                    serde_json::from_str(&registry_json)
                        .map_err(|e| format!("the registry could not be read: {e}"))?;
                let available = registry.engines.iter().filter(|e| e.available).count();
                if available == 0 {
                    return Err(
                        "the capability probe reported no available engines; the native \
                         bundle is missing or unloadable"
                            .to_string(),
                    );
                }
                Ok(available)
            })();

            match verdict {
                Ok(available) => {
                    tracing::info!(available_engines = available, "smoke check passed");
                    eprintln!("smoke: ok, {available} engine(s) available");
                    std::process::exit(0);
                }
                Err(why) => {
                    tracing::error!(reason = %why, "smoke check failed");
                    eprintln!("smoke: FAILED — {why}");
                    std::process::exit(SMOKE_FAILED);
                }
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| {
            eprintln!("smoke: FAILED — the check thread could not start: {e}");
            std::process::exit(SMOKE_FAILED);
        });
}

/// Entry point used by `main.rs`.
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    tauri::Builder::default()
        // The dialog plugin is the only plugin the webview can reach. It is what makes the
        // handle model possible at all: a native picker is how a path becomes authorised.
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol(artifact::SCHEME, artifact::handle)
        .setup(|app| {
            let state = build_state(app.handle())?;
            app.manage(state);
            // Probe the engines now, on its own thread, so the registry the About panel
            // shows really is "as probed at startup" and its `probed_at` is this session's
            // start time. Nothing waits for it.
            commands::app::probe_at_startup(app.handle().clone());
            if smoke_requested() {
                run_smoke_check(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                if let Some(state) = window.app_handle().try_state::<AppState>() {
                    // Stop scanning immediately; the scheduler's own `Drop` kills the
                    // workers and the scratch directory is swept by the next launch.
                    state.scans.read().cancel_all();
                }
            }
        })
        .invoke_handler(commands::handler())
        .run(tauri::generate_context!())
        .expect("error while running DetailOriented Pro");
}
