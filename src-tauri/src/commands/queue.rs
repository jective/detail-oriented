//! Queue inspection: listing, removal, per-item inspection, thumbnails, validation.

use crate::artifact::{content_type_for, ArtifactKind};
use crate::state::{artifact_url, AppState};
use do_protocol::{Request, Response};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::inspect::ImageInfo;
use do_types::queue::{QueueItem, ValidationResult};
use do_types::settings::ExportSettings;
use do_types::Format;
use serde::Serialize;
use tauri::State;

/// A thumbnail the page can load through the artifact protocol.
#[derive(Debug, Clone, Serialize)]
pub struct ThumbnailResponse {
    /// `do-artifact://…` URL of a PNG.
    pub url: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// The result of retargeting settings at a different destination format.
#[derive(Debug, Clone, Serialize)]
pub struct MigratedSettings {
    /// The converted settings.
    pub settings: ExportSettings,
    /// One note per parameter that was dropped, clamped or replaced.
    pub notes: Vec<String>,
}

/// Every queued item, in the order it was added.
#[tauri::command]
pub fn queue_list(state: State<'_, AppState>) -> DoResult<Vec<QueueItem>> {
    Ok(state.queue.read().list())
}

/// Remove items from the queue. Their files are untouched.
#[tauri::command]
pub fn queue_remove(state: State<'_, AppState>, ids: Vec<String>) -> DoResult<()> {
    state.queue.write().remove(&ids);
    Ok(())
}

/// Empty the queue. Files are untouched.
#[tauri::command]
pub fn queue_clear(state: State<'_, AppState>) -> DoResult<()> {
    state.queue.write().clear();
    Ok(())
}

/// Run one worker request in the interactive lane, off the calling thread.
async fn ask(state: &State<'_, AppState>, request: Request) -> DoResult<Response> {
    let scheduler = state.scheduler.clone();
    tauri::async_runtime::spawn_blocking(move || scheduler.request_now(request))
        .await
        .map_err(|e| DoError::internal(format!("a worker request task failed: {e}")))?
}

/// Inspect one item: dimensions, bit depth, frames, colour, metadata presence.
///
/// The result is cached on the queue entry, because the queue list is re-read on every UI
/// refresh and re-inspecting a file the user is scrolling past would keep a worker busy for
/// no reason.
#[tauri::command]
pub async fn inspect_item(state: State<'_, AppState>, id: String) -> DoResult<ImageInfo> {
    if let Some(info) = state
        .queue
        .read()
        .get(&id)
        .ok()
        .and_then(|e| e.public.info.clone())
    {
        return Ok(info);
    }
    let path = state.source_path(&id)?;
    let response = ask(
        &state,
        Request::Inspect {
            path: path.display().to_string(),
        },
    )
    .await?;

    let info = match response {
        Response::Inspected(info) => info,
        Response::Error(e) => return Err(e),
        other => return Err(unexpected("inspection", &other)),
    };

    // One write lock, taken once. Reading the entry and writing it back would need two
    // guards, and `parking_lot`'s `RwLock` is not reentrant — see `Queue::set_info`.
    state.queue.write().set_info(&id, info.clone());
    Ok(info)
}

/// Render a thumbnail and publish it as a PNG artifact.
///
/// The worker returns a raw RGBA8 buffer — it does not encode PNGs, because encoding one
/// there would mean a second decode in the webview *and* a codec dependency in a place that
/// only needs pixels. The app packs those pixels into a PNG here, which is cheap at
/// thumbnail sizes and gives the page something an `<img>` can display directly.
#[tauri::command]
pub async fn thumbnail(
    state: State<'_, AppState>,
    id: String,
    long_edge: u32,
) -> DoResult<ThumbnailResponse> {
    let long_edge = long_edge.clamp(16, 2048);
    let path = state.source_path(&id)?;
    let response = ask(
        &state,
        Request::Thumbnail {
            path: path.display().to_string(),
            long_edge,
        },
    )
    .await?;

    let (samples, artifact) = match response {
        Response::Thumbnail { samples, artifact } => (samples, artifact),
        Response::Error(e) => return Err(e),
        other => return Err(unexpected("a thumbnail", &other)),
    };

    do_protocol::validate_rel_path(&artifact.rel_path)?;
    let raw_path = state.paths.scratch_dir.join(&artifact.rel_path);
    let png_rel = format!("thumb-{}-{long_edge}.png", crate::state::new_handle());
    let png_path = state.paths.scratch_dir.join(&png_rel);

    let width = samples.width;
    let height = samples.height;
    let stride = samples.stride as usize;
    let channels = samples.channels;
    let raw = std::fs::read(&raw_path)?;
    // The worker's buffer stays in scratch only as long as it takes to repack it.
    let _ = std::fs::remove_file(&raw_path);

    if channels != 4 {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "The image worker returned a thumbnail that is not 8-bit RGBA",
        )
        .with_detail(format!("{channels} channels, format {:?}", samples.format)));
    }
    let needed = stride
        .checked_mul(height as usize)
        .ok_or_else(|| DoError::internal("thumbnail dimensions overflowed"))?;
    if raw.len() < needed {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "The image worker returned a truncated thumbnail",
        )
        .with_detail(format!("{} bytes, expected {needed}", raw.len())));
    }

    write_rgba8_png(&png_path, &raw, width, height, stride)?;
    let handle = state
        .artifacts
        .write()
        .register(&png_rel, content_type_for(ArtifactKind::Png))?;

    Ok(ThumbnailResponse {
        url: artifact_url(&handle),
        width,
        height,
    })
}

/// Write an RGBA8 buffer as a PNG, honouring the source stride.
///
/// Shared with the preview publisher in `interactive.rs`: the worker hands the app raw
/// display buffers and the frontend resolver expects PNGs, so this is the one place that
/// repacks them.
pub fn write_rgba8_png(
    dest: &std::path::Path,
    raw: &[u8],
    width: u32,
    height: u32,
    stride: usize,
) -> DoResult<()> {
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| DoError::internal(format!("a {width}-pixel row overflows a byte count")))?;
    if stride < row_bytes {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "The image worker described a buffer whose rows are shorter than its width",
        )
        .with_detail(format!(
            "stride {stride} < {row_bytes} bytes for {width} RGBA pixels"
        )));
    }
    let needed = stride
        .checked_mul(height as usize)
        .ok_or_else(|| DoError::internal("the buffer dimensions overflowed"))?;
    if raw.len() < needed {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "The image worker returned a truncated pixel buffer",
        )
        .with_detail(format!("{} bytes, expected {needed}", raw.len())));
    }

    let file = std::fs::File::create(dest)?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| DoError::internal(format!("the image could not be written: {e}")))?;
    let mut packed = Vec::with_capacity(row_bytes * height as usize);
    for y in 0..height as usize {
        let start = y * stride;
        packed.extend_from_slice(&raw[start..start + row_bytes]);
    }
    writer
        .write_image_data(&packed)
        .map_err(|e| DoError::internal(format!("the image could not be written: {e}")))?;
    writer
        .finish()
        .map_err(|e| DoError::internal(format!("the image could not be finished: {e}")))?;
    Ok(())
}

/// Validate settings against one source without doing any work.
#[tauri::command]
pub async fn validate_settings(
    state: State<'_, AppState>,
    id: String,
    settings: ExportSettings,
) -> DoResult<ValidationResult> {
    let path = state.source_path(&id)?;
    let response = ask(
        &state,
        Request::Validate {
            path: path.display().to_string(),
            settings,
        },
    )
    .await?;
    match response {
        Response::Validated {
            changes,
            errors,
            warnings,
        } => Ok(ValidationResult {
            changes,
            errors,
            warnings,
        }),
        Response::Error(e) => Err(e),
        other => Err(unexpected("validation", &other)),
    }
}

/// Retarget settings at a different destination format, reporting what could not come with
/// them.
///
/// Format-specific parameters do not translate: a JPEG's chroma subsampling has no meaning
/// in PNG, and AVIF's speed has no counterpart in JPEG. Rather than silently dropping them
/// (which loses a user's deliberate choice without telling them) or refusing outright
/// (which makes changing format tedious), the encoder block is replaced with that format's
/// defaults, every non-encoder setting is carried over unchanged, and each dropped block is
/// named in `notes`.
#[tauri::command]
pub fn migrate_settings(
    _state: State<'_, AppState>,
    settings: ExportSettings,
    format: String,
) -> DoResult<MigratedSettings> {
    let target = parse_format(&format)?;
    let from = settings.encode.format();
    if from == target {
        return Ok(MigratedSettings {
            settings,
            notes: vec![],
        });
    }
    let encode = do_types::params::EncodeParams::default_for(target).ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedByFormat,
            format!(
                "{} cannot be written by this application",
                target.display_name()
            ),
        )
        .with_detail(format!("{target:?} is an import-only format"))
        .with_suggestion("Choose a destination format such as PNG, JPEG, WebP, AVIF or JPEG XL.")
    })?;

    let mut notes = vec![format!(
        "{} encoder settings were replaced with {} defaults; parameters do not carry across \
         formats.",
        from.display_name(),
        target.display_name()
    )];
    let claimed_lossless = settings.encode.claims_lossless();
    let mut migrated = ExportSettings { encode, ..settings };

    // The loss contract is a promise, not a preference: carrying "sample lossless" onto a
    // format whose default parameters are lossy would make the app claim something it is
    // not going to deliver. Validation in the worker is the authority, but flagging it here
    // means the user sees it at the moment they change the format.
    if claimed_lossless && !migrated.encode.claims_lossless() {
        notes.push(format!(
            "{} defaults are not lossless. Check the quality settings before exporting, or \
             choose a lossless mode for {}.",
            target.display_name(),
            target.display_name()
        ));
    }
    if migrated.schema_version != do_types::settings::SETTINGS_SCHEMA_VERSION {
        migrated.schema_version = do_types::settings::SETTINGS_SCHEMA_VERSION;
        notes.push("The settings were updated to the current schema version.".to_string());
    }
    Ok(MigratedSettings {
        settings: migrated,
        notes,
    })
}

/// Parse the format name the frontend sends (the serde `snake_case` name, or the extension).
fn parse_format(name: &str) -> DoResult<Format> {
    let wanted = name.trim().to_ascii_lowercase();
    const ALL: &[Format] = &[
        Format::Jpeg,
        Format::Png,
        Format::Apng,
        Format::Webp,
        Format::Avif,
        Format::Jxl,
        Format::Tiff,
        Format::Heif,
        Format::Gif,
        Format::Bmp,
        Format::Ico,
        Format::Qoi,
        Format::Svg,
        Format::Psd,
        Format::Exr,
        Format::Jp2,
        Format::Pnm,
        Format::Tga,
        Format::CameraRaw,
    ];
    ALL.iter()
        .copied()
        .find(|f| {
            format!("{f:?}").to_ascii_lowercase() == wanted
                || f.default_extension() == wanted
                || f.extensions().contains(&wanted.as_str())
        })
        .ok_or_else(|| {
            DoError::new(
                ErrorCode::UnrecognizedInput,
                format!("`{name}` is not a format this application knows"),
            )
        })
}

/// Uniform error for a worker that answered the wrong kind of response.
pub fn unexpected(what: &str, got: &Response) -> DoError {
    DoError::new(
        ErrorCode::ProtocolError,
        format!("The image worker answered {what} with something unexpected"),
    )
    .with_detail(format!("{got:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_parse_from_both_their_name_and_their_extension() {
        assert_eq!(parse_format("jpeg").unwrap(), Format::Jpeg);
        assert_eq!(parse_format("Jpeg").unwrap(), Format::Jpeg);
        assert_eq!(parse_format("jpg").unwrap(), Format::Jpeg);
        assert_eq!(parse_format("avif").unwrap(), Format::Avif);
        assert_eq!(parse_format("jxl").unwrap(), Format::Jxl);
        assert!(parse_format("nonesuch").is_err());
    }
}
