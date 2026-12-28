//! Where the pipeline gets its codec adapters.
//!
//! `do-codecs` owns the concrete `Decoder`/`Encoder` implementations and their registry
//! (workstream A). The pipeline reaches them through this indirection for two reasons:
//!
//! * the [`crate::Env`] struct is a fixed contract with `do-worker`, so a provider cannot
//!   be threaded in as a field without changing it;
//! * tests need to drive the whole export path against `Fake*` adapters without a native
//!   bundle, and internal functions therefore take `&dyn CodecProvider` explicitly.
//!
//! [`DoCodecsProvider`] is the real provider and delegates straight to
//! `do_codecs::registry`. [`UnavailableCodecs`] remains as the "nothing is registered"
//! answer: it returns a structured `UnsupportedByEngine` error naming the missing piece —
//! never a silent fallback or a guessed adapter.

use do_codecs::api::{Decoder, Encoder};
use do_codecs::context::CodecContext;
use do_types::capability::EngineInfo;
use do_types::capability::ResourceLimits;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use std::sync::{Arc, OnceLock, RwLock};

/// Supplies codec adapters to the pipeline.
pub trait CodecProvider: Send + Sync {
    /// The decoder this build prefers for `format`.
    fn decoder_for(&self, format: Format) -> Option<Arc<dyn Decoder>>;

    /// The encoder for `format`, optionally pinned to a specific engine.
    fn encoder_for(&self, format: Format, engine: Option<EngineId>) -> DoResult<Arc<dyn Encoder>>;

    /// A decoder for `format` that is **not** `exclude`, so verification does not simply
    /// ask the encoder's own library whether it liked its own output. `None` when this
    /// build has only one decoder for the format — the caller then says so in the report
    /// instead of pretending the check was independent.
    fn verification_decoder_for(
        &self,
        format: Format,
        exclude: EngineId,
    ) -> Option<Arc<dyn Decoder>>;

    /// Engines this provider can offer, with runtime versions.
    fn engines(&self) -> Vec<EngineInfo>;

    /// The codec context this provider builds adapters from, when it is the real registry.
    ///
    /// `None` — the default, and what every test double gets without changing — means this
    /// provider has no native bundle, so nothing below `do-codecs`' own verification module
    /// can be reached and [`crate::verify_output`] uses the registry-decoder path instead.
    ///
    /// It exists because `do_codecs::verify` carries an **independent-reader table**
    /// (`verify::independent_engine`) that the registry's decoder list does not: the
    /// registry offers one *adapter* per format, so `verification_decoder_for` has nothing
    /// to return for WebP, JPEG XL or TIFF, while `do_codecs::verify` reopens those with
    /// `image-webp`, `jxl-oxide` and the `tiff` crate respectively — engines that share no
    /// code with the encoder. Before integration pass I1 the pipeline never used any of it,
    /// so every JPEG, WebP and JPEG XL export reported `NotVerified` even though the second
    /// reader was compiled in. Workstream C called that "the single biggest gap in what the
    /// app can honestly claim about an export" (`docs/dev/handoffs.md` § "C → G" 2).
    fn codec_context(&self) -> Option<&CodecContext> {
        None
    }
}

/// The provider used before `do-codecs` installs a real registry.
#[derive(Debug, Default)]
pub struct UnavailableCodecs;

fn missing(what: &str) -> DoError {
    DoError::new(
        ErrorCode::UnsupportedByEngine,
        format!("no {what} adapter is registered in this build"),
    )
    .with_detail(
        "do_pipeline::provider::install has not been called; the do-codecs registry is not \
         wired up yet (see docs/dev/handoffs.md § A → B).",
    )
}

impl CodecProvider for UnavailableCodecs {
    fn decoder_for(&self, _format: Format) -> Option<Arc<dyn Decoder>> {
        None
    }
    fn encoder_for(&self, format: Format, _engine: Option<EngineId>) -> DoResult<Arc<dyn Encoder>> {
        Err(missing(format.display_name()))
    }
    fn verification_decoder_for(
        &self,
        _format: Format,
        _exclude: EngineId,
    ) -> Option<Arc<dyn Decoder>> {
        None
    }
    fn engines(&self) -> Vec<EngineInfo> {
        Vec::new()
    }
}

/// The real provider: `do_codecs::registry` over a [`CodecContext`].
///
/// Each method is one call into the registry, which decides availability itself — a
/// helper-backed adapter is only listed when its executable is present in this
/// installation, and an explicitly requested engine that is missing fails rather than
/// being substituted.
///
/// [`CodecProvider::verification_decoder_for`] filters the registry's preference-ordered
/// decoder list to the first engine that is **not** the one that wrote the file. When the
/// format has only one reader here the result is `None`, and `verify_output` reports
/// `Verification::NotVerified` with that reason instead of claiming an independent check.
pub struct DoCodecsProvider {
    ctx: CodecContext,
}

impl DoCodecsProvider {
    /// Build one for a native bundle directory (the `bin/` directory) and limits.
    pub fn new(native_bin_dir: impl Into<std::path::PathBuf>, limits: ResourceLimits) -> Self {
        Self {
            ctx: CodecContext::new(native_bin_dir).with_limits(limits),
        }
    }

    /// The context the registry calls will receive.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }
}

impl CodecProvider for DoCodecsProvider {
    fn decoder_for(&self, format: Format) -> Option<Arc<dyn Decoder>> {
        do_codecs::registry::decoder_for(&self.ctx, format)
    }
    fn encoder_for(&self, format: Format, engine: Option<EngineId>) -> DoResult<Arc<dyn Encoder>> {
        do_codecs::registry::encoder_for(&self.ctx, format, engine)
    }
    fn verification_decoder_for(
        &self,
        format: Format,
        exclude: EngineId,
    ) -> Option<Arc<dyn Decoder>> {
        do_codecs::registry::decoders_for(&self.ctx, format)
            .into_iter()
            .find(|d| d.probe().id != exclude)
    }
    fn engines(&self) -> Vec<EngineInfo> {
        // One entry per distinct engine, from the adapters' own probes: an engine that is
        // not really here never reaches this list, because `decoders_for` drops
        // unavailable adapters and `encoder_for` refuses to build one.
        let mut out: Vec<EngineInfo> = Vec::new();
        let mut seen: Vec<EngineId> = Vec::new();
        let push = |info: EngineInfo, seen: &mut Vec<EngineId>, out: &mut Vec<EngineInfo>| {
            if !seen.contains(&info.id) {
                seen.push(info.id);
                out.push(info);
            }
        };
        for f in Format::ALL {
            for d in do_codecs::registry::decoders_for(&self.ctx, f) {
                push(d.probe(), &mut seen, &mut out);
            }
            for e in do_codecs::registry::encode_engines(&self.ctx, f) {
                if let Ok(enc) = do_codecs::registry::encoder_for(&self.ctx, f, Some(e)) {
                    push(enc.probe(), &mut seen, &mut out);
                }
            }
        }
        out
    }
    fn codec_context(&self) -> Option<&CodecContext> {
        Some(&self.ctx)
    }
}

static PROVIDER: OnceLock<RwLock<Option<Arc<dyn CodecProvider>>>> = OnceLock::new();

fn slot() -> &'static RwLock<Option<Arc<dyn CodecProvider>>> {
    PROVIDER.get_or_init(|| RwLock::new(None))
}

/// Install the process-wide codec provider, overriding the default.
///
/// The worker may call this at start-up; tests install a `Fake*` provider. When it is
/// never called, [`resolve`] builds a [`DoCodecsProvider`] from the invocation's native
/// directory.
pub fn install(provider: Arc<dyn CodecProvider>) {
    *slot().write().expect("codec provider lock poisoned") = Some(provider);
}

/// The installed provider, if any.
pub fn provider() -> Option<Arc<dyn CodecProvider>> {
    slot().read().expect("codec provider lock poisoned").clone()
}

/// The provider to use for one invocation: the installed one, or the real registry over
/// this invocation's native bundle.
pub fn resolve(
    native_bin_dir: &std::path::Path,
    limits: &ResourceLimits,
) -> Arc<dyn CodecProvider> {
    provider().unwrap_or_else(|| Arc::new(DoCodecsProvider::new(native_bin_dir, limits.clone())))
}

/// Fetch a decoder or fail with the standard "no adapter" error.
pub fn require_decoder(p: &dyn CodecProvider, format: Format) -> DoResult<Arc<dyn Decoder>> {
    p.decoder_for(format)
        .ok_or_else(|| missing(&format!("{} decoding", format.display_name())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_provider_fails_loudly() {
        let p = UnavailableCodecs;
        assert!(p.decoder_for(Format::Png).is_none());
        let e = match p.encoder_for(Format::Png, None) {
            Err(e) => e,
            Ok(_) => panic!("the default provider must not supply an encoder"),
        };
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.is_some());
        assert!(p.engines().is_empty());
    }
}
