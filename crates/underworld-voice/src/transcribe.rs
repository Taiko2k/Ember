use crate::{clean_transcript, Device, VoiceConfig};
use anyhow::{anyhow, Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

pub struct Output {
    pub text: String,
    pub millis: u64,
}

/// Whisper wrapper usable without PipeWire (the CLI's `--wav` mode uses it directly).
pub struct Transcriber {
    // Drop the state first, then release the model context.
    state: WhisperState,
    _ctx: WhisperContext,
    language: Option<String>,
    threads: i32,
    shrink_ctx: bool,
}

/// Whether there is something that can be a model.
pub(crate) fn check(model_path: &std::path::Path) -> Result<()> {
    let meta = std::fs::metadata(model_path).with_context(|| format!("model not found: {}", model_path.display()))?;
    if meta.len() < 10_000_000 {
        return Err(anyhow!("model file looks truncated ({} bytes)", meta.len()));
    }
    Ok(())
}

impl Transcriber {
    pub fn load(cfg: &VoiceConfig) -> Result<Self> {
        Self::load_path(cfg, &cfg.model_path)
    }

    /// Load `model_path` with the device/language/threads of `cfg`. English-only models
    /// (`*.en.bin`) force language "en".
    pub fn load_path(cfg: &VoiceConfig, model_path: &std::path::Path) -> Result<Self> {
        check(model_path)?;
        whisper_rs::install_logging_hooks();
        let mut p = WhisperContextParameters::default();
        p.use_gpu(cfg.device == Device::Gpu);
        p.flash_attn(cfg.device == Device::Gpu && std::env::var_os("UNDERWORLD_VOICE_NO_FA").is_none());
        let path = model_path.to_str().ok_or_else(|| anyhow!("non-utf8 model path"))?;
        let ctx = WhisperContext::new_with_params(path, p).map_err(|e| anyhow!("{e:?}"))?;
        let state = ctx.create_state().map_err(|e| anyhow!("{e:?}"))?;
        Ok(Self { state, _ctx: ctx, language: if model_path.to_string_lossy().contains(".en.") { Some("en".into()) } else { cfg.language.clone() }, threads: cfg.threads.max(1), shrink_ctx: cfg.shrink_audio_ctx })
    }

    /// `audio`: 16 kHz mono f32.
    pub fn transcribe(&mut self, audio: &[f32]) -> Result<Output> {
        Ok(self.transcribe_abortable(audio, None, None)?.expect("not aborted"))
    }

    /// Like `transcribe`, but aborts (returning `None`) once `epoch` differs from its value at
    /// call time, or `stop` becomes true.
    pub fn transcribe_abortable(
        &mut self,
        audio: &[f32],
        epoch: Option<Arc<AtomicU64>>,
        stop: Option<Arc<AtomicBool>>,
    ) -> Result<Option<Output>> {
        let t0 = Instant::now();
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(self.threads);
        params.set_language(Some(self.language.as_deref().unwrap_or("auto")));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        if self.shrink_ctx {
            // The encoder always runs on a 30 s window (1500 frames) unless told otherwise;
            // shrink it to the utterance (50 frames/s + margin). Big speed-up for short speech.
            let frames = ((audio.len() as f32 / 16_000.0) * 50.0) as i32 + 150;
            params.set_audio_ctx(((frames + 63) / 64 * 64).clamp(384, 1500));
        }
        let e0 = epoch.as_ref().map(|e| e.load(Ordering::SeqCst));
        let aborted = {
            let (epoch, stop) = (epoch.clone(), stop.clone());
            move || {
                epoch.as_ref().is_some_and(|e| Some(e.load(Ordering::SeqCst)) != e0)
                    || stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed))
            }
        };
        if aborted() {
            return Ok(None);
        }
        // whisper-rs 0.16's set_abort_callback_safe casts the user-data pointer to the concrete
        // closure type but stores a Box<Box<dyn FnMut>>; passing F = Box<dyn FnMut() -> bool>
        // makes the two agree. (Leaks one small box per call; negligible.)
        let cb: Box<dyn FnMut() -> bool> = Box::new(aborted.clone());
        params.set_abort_callback_safe::<_, Box<dyn FnMut() -> bool>>(cb);
        let r = self.state.full(params, audio);
        if aborted() {
            return Ok(None);
        }
        r.map_err(|e| anyhow!("{e:?}"))?;
        let mut text = String::new();
        for seg in self.state.as_iter() {
            text.push(' ');
            text.push_str(&seg.to_str_lossy().map_err(|e| anyhow!("{e:?}"))?);
        }
        Ok(Some(Output { text: clean_transcript(&text), millis: t0.elapsed().as_millis() as u64 }))
    }
}
