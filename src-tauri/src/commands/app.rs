//! Version, capabilities and persisted application settings.

use crate::events;
use crate::state::{save_settings, AppState};
use do_types::capability::CapabilityRegistry;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::queue::AppSettings;
use tauri::{Manager, State};

/// Application version, as compiled in.
#[tauri::command]
pub fn app_version() -> DoResult<String> {
    Ok(env!("CARGO_PKG_VERSION").to_string())
}

/// The capability registry: what every bundled engine can actually do, probed in a worker.
///
/// # `probed_at` and the sentence the About panel prints
///
/// The panel says the registry is "as probed at startup from the engines it loaded", and
/// [`probe_at_startup`] is what makes that true: the probe is kicked off from `setup`, so
/// `probed_at` is this session's start time rather than whenever the page first happened to
/// ask. There is **no** cross-launch cache of any kind — the registry lives in
/// `AppState::capabilities` and dies with the process — so `probed_at` is always the instant
/// the probe that produced the served registry ran.
///
/// It is a **UTC** instant. A reader twelve hours east of UTC sees the previous calendar
/// date on it for half of every day, which is what led workstream D to read a fresh probe as
/// a cached one (`docs/dev/handoffs.md` § "D2 → backend", observation).
///
/// A probe failure is returned as an error and **not** cached, so the UI (or the next
/// caller) can retry rather than being stuck with an empty capability set for the session.
#[tauri::command]
pub async fn capabilities(state: State<'_, AppState>) -> DoResult<CapabilityRegistry> {
    if let Some(cached) = state.capabilities.read().clone() {
        return Ok(cached);
    }
    let scheduler = state.scheduler.clone();
    let registry = tauri::async_runtime::spawn_blocking(move || probe_registry(&scheduler))
        .await
        .map_err(|e| DoError::internal(format!("the capability probe task failed: {e}")))??;

    *state.capabilities.write() = Some(registry.clone());
    events::emit(&state.app, events::CAPABILITIES_CHANGED, registry.clone());
    Ok(registry)
}

/// Run one `Probe` in a worker and parse the registry it answers with. Blocking.
fn probe_registry(scheduler: &do_scheduler::Scheduler) -> DoResult<CapabilityRegistry> {
    match scheduler.request_now(do_protocol::Request::Probe)? {
        do_protocol::Response::Capabilities { registry_json } => {
            serde_json::from_str::<CapabilityRegistry>(&registry_json).map_err(|e| {
                DoError::new(
                    ErrorCode::ProtocolError,
                    "The image worker reported capabilities this version cannot read",
                )
                .with_detail(format!("{e}: {registry_json}"))
            })
        }
        do_protocol::Response::Error(e) => Err(e),
        other => Err(DoError::new(
            ErrorCode::ProtocolError,
            "The image worker answered a capability probe with something else",
        )
        .with_detail(format!("{other:?}"))),
    }
}

/// Probe the engines once, from `setup`, on a thread of its own.
///
/// Two reasons this is not left to the page's first `capabilities` call:
///
/// 1. **The About panel's wording.** It says "as probed at startup". With a lazy probe that
///    was only approximately true — the probe happened whenever something first asked, and
///    `probed_at` was that moment, which could be minutes into a session.
/// 2. **`registry` is what validates every preset.** `preset_library` and `preset_validate`
///    read `state.capabilities` directly and report "not validated" when it is `None`, so
///    the first few seconds of a session answered those with less than they could.
///
/// It is deliberately *not* awaited: the window must open without waiting for a handful of
/// helper `--version` launches. A failure is logged and left uncached, exactly as the lazy
/// path does, so the page's own call retries it.
pub fn probe_at_startup(app: tauri::AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("do-capability-probe".into())
        .spawn(move || {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            if state.capabilities.read().is_some() {
                return;
            }
            match probe_registry(&state.scheduler) {
                Ok(registry) => {
                    tracing::info!(
                        probed_at = %registry.probed_at,
                        engines = registry.engines.iter().filter(|e| e.available).count(),
                        "capability registry probed at startup"
                    );
                    *state.capabilities.write() = Some(registry.clone());
                    events::emit(&state.app, events::CAPABILITIES_CHANGED, registry);
                }
                // Not fatal, and not cached: the page's own `capabilities` call will try
                // again and surface the reason to the user.
                Err(e) => tracing::warn!(
                    error = %e,
                    "the start-up capability probe failed; it will be retried on demand"
                ),
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "the start-up capability probe thread could not start");
    }
}

// The persisted UI settings.
#[tauri::command]
pub fn app_settings_get(state: State<'_, AppState>) -> DoResult<AppSettings> {
    Ok(state.settings.read().clone())
}

/// Replace the persisted UI settings.
///
/// Written through to disk immediately: settings are small, and a preference that survives
/// only until the next crash is worse than none.
#[tauri::command]
pub fn app_settings_set(state: State<'_, AppState>, settings: AppSettings) -> DoResult<()> {
    save_settings(&state.paths.settings_file(), &settings)?;
    *state.settings.write() = settings;
    Ok(())
}
