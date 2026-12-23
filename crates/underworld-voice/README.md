# underworld-voice

Push-to-talk speech-to-text: PipeWire capture (16 kHz mono f32) + whisper.cpp via `whisper-rs` 0.16
(HIP, Vulkan or CPU). Model: `$XDG_DATA_HOME/underworld/models/ggml-large-v3-turbo.bin` (default `~/.local/share/underworld/models/`) (1.6 GB).
Whisper runs on a worker thread. Recording controls and event polling return without
waiting for the worker. Calling `Voice::shutdown()` or dropping the handle requests
shutdown and waits up to five seconds for the worker to release its models and exit.
`shutdown()` returns whether the worker joined successfully.

## API

```rust
let mut voice = Voice::new(VoiceConfig {
    model_path, source: Some("beyond_mic_boosted".into()), // None = default source; "<sink>.monitor" captures a sink
    device: Device::Gpu,            // or Cpu
    language: None,                 // None = auto, Some("en") = fixed
    threads: 4, min_press_secs: 0.3,
    partial_model: Some(base.en path), // small model for live Partial passes only; None = use main model
    partial_interval: Some(Duration::from_secs(1)), // None disables live partials
    shrink_audio_ctx: false,        // faster for short clips on CPU but less accurate
});
voice.start();   // B pressed: begin capture
voice.stop();    // B released: final transcription on the worker
voice.cancel();  // discard recording and any in-flight pass; emits Cancelled, no Text follows
for ev in voice.events() { ... } // non-blocking drain, call once per frame
```

Events: `Ready{load_ms}` (model loaded), `Recording{level}` (0..1, log-scaled RMS, ~20 Hz),
`Partial(String)` (live text, see below), `Transcribing`, `Stats{audio_secs,transcribe_ms}`,
`Text(String)` (final), `Cancelled`, `Notice(String)` (info, e.g. CPU fallback), `Error(String)`.

- Presses < 0.3 s and silent recordings produce no event besides `Recording`s. Leading/trailing silence is
  trimmed (adaptive to the noise floor, 160 ms padding). `[BLANK_AUDIO]`, `(music)`, `*sighs*`, notes are stripped.
- `start()` before `Ready` works; the transcription queues behind the model load.
- Partials: while recording, the worker re-runs Whisper on the whole growing buffer; passes never overlap, the
  next starts `partial_interval` after the previous one finished (so a slow pass just skips ticks). Stop and cancel
  abort a running partial. `Partial` is only sent when the text changed. The final `Text` is a full separate pass.
- `cancel()` also drops already-queued Partial/Text events, so none arrive after `Cancelled`.
- `Transcriber` (no PipeWire) and `prepare_utterance`/`clean_transcript` are public for tests/CLI.

## Build notes

- Backends (cargo features, at most one; enabling both is a compile error): `hip` (default; ROCm hipBLAS,
  AMD only, ~10x faster than Vulkan), `vulkan` (any GPU with a Vulkan driver; needs `cmake`, `clang`,
  Vulkan headers, `glslc`), or neither = CPU-only (`--no-default-features`). `underworld_voice::BACKEND` names the
  compiled-in one and is logged when the worker starts. NVIDIA CUDA is not supported (use `vulkan`).
  HIP: `PATH=/opt/rocm/bin:$PATH cargo build --release -p underworld-voice` (for the GPUs in this machine; `AMDGPU_TARGETS=gfx1100` picks one)
  (needs hipcc, hipblas, rocblas; HIP_PATH defaults to /opt/rocm). Runtime links libhipblas/librocblas/libamdhip64 from /opt/rocm/lib.
  Vulkan: `cargo build --release -p underworld-voice --no-default-features --features vulkan`. In the host these are
  the `voice-hip` / `voice-vulkan` features; `tools/build-host.sh` picks one.
- Loading: the models are loaded when the first recording begins, while it is captured, and freed after
  `VoiceConfig::unload_after` (5 minutes) without one. `None` loads them at once and keeps them. With large-v3-turbo
  that frees about 2.2 GB of graphics memory.
- Runtime fallback: if the model fails to initialise with `Device::Gpu`, the worker logs it, retries with
  `Device::Cpu` and emits `VoiceEvent::Notice("Speech runs on the CPU (GPU backend unavailable): slower")`
  (not an `Error`). The host shows it once with the next dictation.
- AVX2/FMA: whisper-rs-sys passes `-march=x86-64`; the workspace `.cargo/config.toml` `[env]` sets `GGML_NATIVE=ON`, so builds use what the building machine's CPU supports.
- whisper-rs 0.16 bug worked around: `set_abort_callback_safe` casts the user pointer to the wrong type
  (segfault); we pass `F = Box<dyn FnMut() -> bool>` (leaks one tiny box per pass).
- Debug: `UNDERWORLD_VOICE_DUMP=file.wav` saves the raw capture; `UNDERWORLD_VOICE_NO_FA=1` disables flash attention (Whisper logs are not routed).

## CLI

```
voice-test --seconds N [--source NAME] [--cpu|--gpu] [--lang xx] [--threads N] [--no-partial] [--cancel | --cancel-inflight]
voice-test --wav FILE [--cpu|--gpu] [--repeat N] [--shrink-ctx]
```
Test WAVs: `espeak-ng -w x.wav "text"` (espeak-ng is installed). To test capture without speaking: create a null sink
(`pactl load-module module-null-sink sink_name=vtest media.class=Audio/Sink`), `pw-play --target vtest x.wav`, and
`voice-test --seconds 9 --source vtest.monitor` (unload the module afterwards).

## Measurements (Ryzen 7 5800X3D, RX 7900 XTX, espeak clips of 2.2 / 7 / 18 s, greedy, steady state)

Machine was shared with other builds, so CPU numbers are pessimistic. Warm-cache model load: 0.4-0.6 s (large), 0.17 s (base.en).

| Backend / model / option | 2.2 s | 7 s | 18 s | Accuracy | Frame impact (1.3 ms probe job @75 Hz) |
|---|---|---|---|---|---|
| Vulkan, large-v3-turbo | 2.1 s | 2.2 s | 2.4 s | exact | p50 2.5 / p99 13.5 / max 27.6 ms, 14 of 1046 > 13.3 ms |
| Vulkan, no flash-attn | 5.6 s | | 5.9 s | exact | not tested |
| Vulkan, audio_ctx shrink | 1.8 s | 0.86 s | 2.0 s | 2.2 s clip: garbage ("to go.") | |
| **HIP, large-v3-turbo** | **0.18 s** | **0.23 s** | **0.32 s** | exact | p50 1.2 / p99 1.8 / max 2.0 ms (idle: 1.35 / 1.6 / 6.5), 0 stalls, GPU ~90% busy |
| HIP, no flash-attn | 0.26 s | | 0.40 s | exact | |
| HIP, audio_ctx shrink | 0.07 s | 0.11 s | 0.34 s | 2.2 s clip: garbage ("to go."); 7 s ok | |
| CPU, large-v3-turbo | 15 s | 15.6 s | 16 s | exact | none on GPU |
| CPU, audio_ctx shrink | 2.8 s | 4.0 s | 10 s | "dock" -> "knock" | none |
| HIP, base.en (partials) | 0.03 s | 0.07 s | 0.16 s | mediocre ("dock"->"knock", some word errors) | p50 1.1 / p99 1.4 / max 6.2 ms, 0 > 13.3 ms (continuous loop) |
| Vulkan, base.en | 0.32 s | 0.51 s | 1.0 s | same | not tested |
| CPU, base.en | 0.41 s | | 0.55 s | same | none on GPU |

On Vulkan the fixed 30 s encoder window dominates (time is length-independent); on HIP it is cheap enough that shrinking
audio_ctx is not worth its accuracy loss (garbage on the shortest clip), so `shrink_audio_ctx` stays off.
Frame impact comes from `examples/vk-latency` (submit-to-fence of a small job on the graphics queue while Whisper loops continuously).
HIP kernels are short, so the hardware interleaves them with the probe; no queue-priority tuning was needed
(`hipStreamCreateWithPriority` is not reachable through whisper-rs).

### Recommendation
- On AMD, build with `hip`. Final pass: large-v3-turbo on HIP (0.2-0.3 s after release, no measurable frame stalls).
- Partials: base.en (`partial_model`, default `$XDG_DATA_HOME/underworld/models/ggml-base.en.bin`), ~1 pass/s, 30-160 ms each on HIP, no frame impact.
  Partial text is less accurate than the final text; the final `Text` always comes from the large model. `partial_model: None` = partials use the main model.
- Without ROCm (the generic path): final pass on Vulkan is 2.2 s with 15-30 ms stalls; use base.en partials on the CPU is not offered per-model yet
  (device is shared), so set `partial_interval: None` or accept GPU contention.
