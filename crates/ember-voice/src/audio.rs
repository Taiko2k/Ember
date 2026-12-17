//! Pure audio helpers: silence trimming, resampling, transcript cleanup.

const RATE: usize = 16_000;
const FRAME: usize = RATE / 50; // 20 ms
const PAD_FRAMES: usize = 8; // 160 ms kept around speech
/// A recording whose loudest frame is below this RMS is treated as silence.
const MIN_SPEECH_RMS: f32 = 0.006;

fn frame_rms(f: &[f32]) -> f32 {
    (f.iter().map(|s| s * s).sum::<f32>() / f.len().max(1) as f32).sqrt()
}

/// Trim leading/trailing silence (adaptive to the noise floor) and return the speech part,
/// or `None` if the recording is silent. Output is padded to at least 1 s with zeros,
/// since whisper behaves badly on very short input.
pub fn prepare_utterance(samples: &[f32]) -> Option<Vec<f32>> {
    if samples.len() < FRAME * 2 {
        return None;
    }
    let rms: Vec<f32> = samples.chunks(FRAME).map(frame_rms).collect();
    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let floor = sorted[sorted.len() / 10];
    let peak = sorted[sorted.len() - 1];
    let thresh = (floor * 3.0).max(MIN_SPEECH_RMS);
    if peak < thresh {
        return None;
    }
    // Require 2 consecutive loud frames to count as speech (ignores clicks).
    let loud = |i: usize| rms[i] >= thresh && rms.get(i + 1).is_some_and(|&n| n >= thresh) || (i > 0 && rms[i] >= thresh && rms[i - 1] >= thresh);
    let first = (0..rms.len()).find(|&i| loud(i))?;
    let last = (0..rms.len()).rev().find(|&i| loud(i))?;
    let a = first.saturating_sub(PAD_FRAMES) * FRAME;
    let b = ((last + 1 + PAD_FRAMES) * FRAME).min(samples.len());
    let mut out = samples[a..b].to_vec();
    if out.len() < RATE + RATE / 10 {
        out.resize(RATE + RATE / 10, 0.0);
    }
    Some(out)
}

/// Linear-interpolation resample (only a fallback; PipeWire normally delivers 16 kHz).
pub fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = (input.len() as f64 / ratio) as usize;
    (0..n)
        .map(|i| {
            let p = i as f64 * ratio;
            let i0 = p as usize;
            let f = (p - i0 as f64) as f32;
            let a = input[i0];
            let b = *input.get(i0 + 1).unwrap_or(&a);
            a + (b - a) * f
        })
        .collect()
}

/// Remove whisper artefacts: `[BLANK_AUDIO]`, `(music)`, `*sigh*`, music notes; collapse whitespace.
pub fn clean_transcript(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut close: Option<char> = None;
    for c in s.chars() {
        match (close, c) {
            (Some(cl), c) if c == cl => close = None,
            (Some(_), _) => {}
            (None, '[') => close = Some(']'),
            (None, '(') => close = Some(')'),
            (None, '*') => close = Some('*'),
            (None, '♪' | '♫') => {}
            (None, c) => out.push(c),
        }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Remove space left before punctuation by a deleted group.
    t.replace(" ,", ",").replace(" .", ".").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32, amp: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| amp * (i as f32 * 0.3).sin()).collect()
    }

    #[test]
    fn cleans_artefacts() {
        assert_eq!(clean_transcript(" [BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript("(music)"), "");
        assert_eq!(clean_transcript("Hello [BLANK_AUDIO] world (laughs) ."), "Hello world.");
        assert_eq!(clean_transcript("♪ la la ♪"), "la la");
        assert_eq!(clean_transcript("*sighs* ok"), "ok");
    }

    #[test]
    fn silence_is_none() {
        assert!(prepare_utterance(&vec![0.0; RATE * 2]).is_none());
        // quiet noise
        let n: Vec<f32> = (0..RATE * 2).map(|i| 0.001 * ((i * 7919 % 100) as f32 / 50.0 - 1.0)).collect();
        assert!(prepare_utterance(&n).is_none());
    }

    #[test]
    fn trims_silence() {
        let mut v = vec![0.0; RATE * 2];
        v.extend(tone(1.0, 0.3));
        v.extend(vec![0.0; RATE * 2]);
        let out = prepare_utterance(&v).unwrap();
        let secs = out.len() as f32 / RATE as f32;
        assert!(secs > 1.0 && secs < 1.5, "{secs}");
    }

    #[test]
    fn click_is_ignored() {
        let mut v = vec![0.0; RATE * 2];
        v[RATE] = 0.9;
        assert!(prepare_utterance(&v).is_none());
    }

    #[test]
    fn resamples() {
        let v = tone(1.0, 0.5);
        let r = resample_linear(&v, 16000, 8000);
        assert!((r.len() as i32 - 8000).abs() <= 1);
    }
}
