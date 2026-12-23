//! voice-test --seconds N | --wav FILE [--cpu] [--model PATH] [--source NAME] [--lang xx] [--threads N] [--repeat N]
use std::time::{Duration, Instant};
use underworld_voice::*;

fn main() -> anyhow::Result<()> {
    env_logger::init();
    // Ready before the recording, to measure only that.
    let mut cfg = VoiceConfig { unload_after: None, ..VoiceConfig::default() };
    let (mut secs, mut wav, mut repeat, mut cancel) = (None::<f32>, None::<String>, 1, false);
    let mut cancel_inflight = false;
    let mut a = std::env::args().skip(1);
    while let Some(k) = a.next() {
        let mut v = || a.next().expect("missing value");
        match k.as_str() {
            "--seconds" => secs = Some(v().parse()?),
            "--wav" => wav = Some(v()),
            "--cpu" => cfg.device = Device::Cpu,
            "--gpu" => cfg.device = Device::Gpu,
            "--model" => cfg.model_path = v().into(),
            "--source" => cfg.source = Some(v()),
            "--lang" => cfg.language = Some(v()),
            "--threads" => cfg.threads = v().parse()?,
            "--repeat" => repeat = v().parse()?,
            "--shrink-ctx" => cfg.shrink_audio_ctx = true,
            "--partial-model" => cfg.partial_model = Some(v().into()),
            "--no-partial-model" => cfg.partial_model = None,
            "--cancel" => cancel = true,
            "--cancel-inflight" => cancel_inflight = true,
            "--no-partial" => cfg.partial_interval = None,
            _ => anyhow::bail!("unknown arg {k}"),
        }
    }
    if let Some(path) = wav {
        let mut r = hound::WavReader::open(&path)?;
        let spec = r.spec();
        let raw: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let m = (1u64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>().map(|s| s.map(|s| s as f32 / m)).collect::<Result<_, _>>()?
            }
            hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
        };
        let ch = spec.channels as usize;
        let mono: Vec<f32> = raw.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
        let audio = resample_linear(&mono, spec.sample_rate, 16_000);
        let audio_secs = audio.len() as f32 / 16_000.0;
        let t = Instant::now();
        let mut tr = Transcriber::load(&cfg)?;
        println!("model load: {} ms ({:?})", t.elapsed().as_millis(), cfg.device);
        let Some(speech) = prepare_utterance(&audio) else {
            println!("silent: no text");
            return Ok(());
        };
        println!("audio {audio_secs:.2} s, after trim {:.2} s", speech.len() as f32 / 16_000.0);
        for i in 0..repeat {
            let o = tr.transcribe(&speech)?;
            println!("run {i}: {} ms  text: {:?}", o.millis, o.text);
        }
        return Ok(());
    }
    let secs = secs.ok_or_else(|| anyhow::anyhow!("need --seconds N or --wav FILE"))?;
    let mut v = Voice::new(cfg);
    println!("waiting for model...");
    loop {
        match v.wait_event(Duration::from_secs(120)) {
            Some(VoiceEvent::Ready { load_ms }) => {
                println!("model loaded in {load_ms} ms");
                break;
            }
            Some(VoiceEvent::Error(e)) => anyhow::bail!(e),
            Some(_) => {}
            None => anyhow::bail!("timeout loading model"),
        }
    }
    println!("recording {secs} s ...");
    let t = Instant::now();
    let t0 = t;
    v.start();
    let (mut maxlvl, mut n) = (0f32, 0);
    while t.elapsed().as_secs_f32() < secs {
        for e in v.events() {
            match e {
                VoiceEvent::Recording { level } => {
                    maxlvl = maxlvl.max(level);
                    n += 1;
                }
                VoiceEvent::Partial(t) => println!("[{:.1}s] partial: {t}", t0.elapsed().as_secs_f32()),
                VoiceEvent::Error(e) => anyhow::bail!(e),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if cancel {
        v.cancel();
        std::thread::sleep(Duration::from_secs(3));
        let evs: Vec<_> = v.events().filter(|e| !matches!(e, VoiceEvent::Recording { .. })).collect();
        println!("after cancel: {evs:?}");
        return Ok(());
    }
    if cancel_inflight {
        v.stop();
        std::thread::sleep(Duration::from_millis(600));
        v.cancel();
        std::thread::sleep(Duration::from_secs(4));
        let evs: Vec<_> = v.events().filter(|e| !matches!(e, VoiceEvent::Recording { .. })).collect();
        println!("after in-flight cancel: {evs:?}");
        return Ok(());
    }
    v.stop();
    let t_stop = Instant::now();
    println!("stopped; {n} level events, max level {maxlvl:.2}");
    let mut got = false;
    while let Some(e) = v.wait_event(Duration::from_secs(5)) {
        match e {
            VoiceEvent::Transcribing => println!("transcribing..."),
            VoiceEvent::Stats { audio_secs, transcribe_ms } => {
                println!("audio {audio_secs:.2} s transcribed in {transcribe_ms} ms")
            }
            VoiceEvent::Partial(p) => println!("partial: {p}"),
            VoiceEvent::Text(t) => {
                println!("TEXT: {t}");
                got = true;
                break;
            }
            VoiceEvent::Discarded { audio_secs, reason } => {
                println!("discarded: {reason:?} ({audio_secs:.2} s of audio)");
                break;
            }
            VoiceEvent::Error(e) => anyhow::bail!(e),
            _ => {}
        }
    }
    if !got {
        println!("no text (short/silent recording or empty transcript), {} ms after stop", t_stop.elapsed().as_millis());
    }
    Ok(())
}
