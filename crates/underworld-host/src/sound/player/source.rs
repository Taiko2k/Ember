//! Decodes a sound file: with Symphonia, in this process, or with the installed ffmpeg for what
//! that can't ([`super::ffmpeg`]). Files come from anywhere: what they claim about sizes is
//! checked, damaged ones may at worst sound damaged, and names and tags are never logged.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::{Error, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{FORMAT_ID_ADTS, FORMAT_ID_AIFF, FORMAT_ID_ISOMP4, FORMAT_ID_MP3, FORMAT_ID_WAVE};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};

use super::ffmpeg::Ffmpeg;
use super::ring::{Frame, Ring};

/// Most that is read to open a file: tags with pictures are skipped or small, and tables too.
const OPENING_BYTES: u64 = 64 << 20;
/// Damaged pieces in a row until we give up.
const PATIENCE: usize = 500;
/// Decoded before the place that is asked for: some formats need a run-up.
const RUN_UP: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Length {
    pub seconds: f64,
    /// From the size of the file: it may be off by a good part.
    pub estimated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Another file is wanted.
    Cancelled,
    PastEnd,
    Missing,
    NotAllowed,
    NotAFile,
    Midi,
    NoFfmpeg,
    Unknown,
    Empty,
    Damaged,
    Disk,
}

impl Trouble {
    pub fn why(self) -> &'static str {
        match self {
            Trouble::Cancelled | Trouble::PastEnd => "",
            Trouble::Missing => "This file isn't there any more",
            Trouble::NotAllowed => "You aren't allowed to read this file",
            Trouble::NotAFile => "This isn't an ordinary file",
            Trouble::Midi => "A MIDI file holds notes, not sound. Underworld can't play it",
            Trouble::NoFfmpeg => "To play this kind of file, install ffmpeg",
            Trouble::Unknown => "Underworld can't play this kind of file",
            Trouble::Empty => "There is no sound in this file",
            Trouble::Damaged => "This file is damaged",
            Trouble::Disk => "The disk reports an error",
        }
    }
}

impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            ErrorKind::ConnectionAborted => Trouble::Cancelled,
            ErrorKind::NotFound => Trouble::Missing,
            ErrorKind::PermissionDenied => Trouble::NotAllowed,
            ErrorKind::UnexpectedEof | ErrorKind::InvalidData | ErrorKind::Other => Trouble::Damaged,
            _ => Trouble::Disk,
        }
    }
}

impl From<Error> for Trouble {
    fn from(e: Error) -> Self {
        match e {
            Error::IoError(e) => e.into(),
            Error::SeekError(SeekErrorKind::OutOfRange) => Trouble::PastEnd,
            Error::Unsupported(_) => Trouble::Unknown,
            _ => Trouble::Damaged,
        }
    }
}

pub enum Got {
    /// Frames at this rate were added.
    Sound(u32),
    /// Not yet.
    Nothing,
    End,
}

/// Which file is wanted now; a job for another one gives up.
#[derive(Clone)]
pub struct Ticket {
    pub ring: Arc<Ring>,
    pub mine: u64,
}

impl Ticket {
    pub fn void(&self) -> bool {
        self.ring.wanted.load(SeqCst) != self.mine
    }
}

pub enum Source {
    Own(Box<Own>),
    Ffmpeg(Ffmpeg),
}

impl Source {
    pub fn open(path: &Path, ticket: &Ticket) -> Result<Self, Trouble> {
        let mut file = open(path)?;
        let mut head = [0; 4];
        let n = file.read(&mut head)?;
        file.rewind()?;
        if &head[..n] == b"MThd" {
            return Err(Trouble::Midi);
        }
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let own = guarded(|| Own::open(file.try_clone()?, extension, ticket));
        match own {
            Ok(own) if !own.better_elsewhere && own.length.is_some() => Ok(Source::Own(Box::new(own))),
            Err(Trouble::Cancelled) => Err(Trouble::Cancelled),
            own => match (Ffmpeg::open(file, ticket), own) {
                (Ok(f), Ok(own)) if !own.better_elsewhere && f.length.is_none() => Ok(Source::Own(Box::new(own))),
                (Ok(f), _) => Ok(Source::Ffmpeg(f)),
                (Err(Trouble::Cancelled), _) => Err(Trouble::Cancelled),
                (Err(_), Ok(own)) => Ok(Source::Own(Box::new(own))),
                // Whatever it is, ffmpeg might know it.
                (Err(Trouble::NoFfmpeg), Err(Trouble::Unknown)) => Err(Trouble::NoFfmpeg),
                (Err(Trouble::Unknown), Err(e)) => Err(e),
                (Err(Trouble::Damaged), _) => Err(Trouble::Damaged),
                (Err(_), Err(e)) => Err(e),
            },
        }
    }

    /// The sound of a film: with ffmpeg only, which also decodes the picture, so that both count
    /// the time in the same way.
    pub fn open_film(path: &Path, ticket: &Ticket) -> Result<Self, Trouble> {
        Ffmpeg::open_film(open(path)?, ticket).map(Source::Ffmpeg)
    }

    /// With ffmpeg, whatever it is; only if that isn't in use already.
    pub fn elsewhere(&self, path: &Path, ticket: &Ticket) -> Result<Self, Trouble> {
        match self {
            Source::Own(_) => Ffmpeg::open(open(path)?, ticket).map(Source::Ffmpeg),
            Source::Ffmpeg(_) => Err(Trouble::Unknown),
        }
    }

    /// The store is full for a while: ffmpeg being silent then is not its fault.
    pub fn waited(&mut self) {
        if let Source::Ffmpeg(s) = self {
            s.waited();
        }
    }

    pub fn length(&self) -> Option<Length> {
        match self {
            Source::Own(s) => s.length,
            Source::Ffmpeg(s) => s.length,
        }
    }

    /// Adds the next frames to `out`. A few milliseconds of work at most, except on a slow disk.
    pub fn read(&mut self, out: &mut Vec<Frame>) -> Result<Got, Trouble> {
        match self {
            Source::Own(s) => guarded(|| s.read(out)),
            Source::Ffmpeg(s) => s.read(out),
        }
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), Trouble> {
        match self {
            Source::Own(s) => guarded(|| s.seek(seconds)),
            Source::Ffmpeg(s) => s.seek(seconds),
        }
    }
}

/// A damaged file may lead a decoder into a place its author didn't think of.
fn guarded<T>(f: impl FnOnce() -> Result<T, Trouble>) -> Result<T, Trouble> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(Err(Trouble::Damaged))
}

/// Opens an ordinary file, and never anything that blocks or acts when it is opened.
pub fn open(path: &Path) -> Result<File, Trouble> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(Trouble::NotAFile);
    }
    // It may be another one by now.
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path)?;
    if f.metadata()?.is_file() { Ok(f) } else { Err(Trouble::NotAFile) }
}

/// The file without the ID3 tag at its start, for the decoder. It stops when another file is
/// wanted, or when opening takes too much.
struct Part {
    file: File,
    start: u64,
    size: u64,
    /// Counted on its own: ffmpeg shares the file.
    at: u64,
    ticket: Ticket,
    budget: Arc<AtomicU64>,
}

impl Read for Part {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ticket.void() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        let n = std::os::unix::fs::FileExt::read_at(&self.file, buf, self.start + self.at)?;
        self.at += n as u64;
        let left = self.budget.load(SeqCst);
        if left < n as u64 {
            return Err(ErrorKind::InvalidData.into());
        }
        if left != u64::MAX {
            self.budget.store(left - n as u64, SeqCst);
        }
        Ok(n)
    }
}

impl Seek for Part {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
            SeekFrom::End(n) => self.size.checked_add_signed(n),
        };
        self.at = to.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl MediaSource for Part {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}

/// Where the sound starts: after ID3 tags, which can hold large pictures and more.
fn after_tags(file: &File, size: u64) -> io::Result<u64> {
    let mut at = 0;
    for _ in 0..8 {
        let mut head = [0; 10];
        if std::os::unix::fs::FileExt::read_at(file, &mut head, at)? < 10 || !head.starts_with(b"ID3") || head[6..].iter().any(|b| *b > 127) {
            break;
        }
        let length = head[6..].iter().fold(0, |n, b| n << 7 | *b as u64);
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        at += 10 + length + footer;
    }
    Ok(if at < size { at } else { 0 })
}

/// An MP3 file says how long it is only in a note in its first frame, if at all.
fn has_note(file: &File, start: u64) -> bool {
    let mut head = [0; 4096];
    let n = std::os::unix::fs::FileExt::read_at(file, &mut head, start).unwrap_or(0);
    head[..n].windows(4).any(|w| matches!(w, b"Xing" | b"Info" | b"VBRI"))
}

pub struct Own {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    options: AudioDecoderOptions,
    track: u32,
    base: Option<TimeBase>,
    pub length: Option<Length>,
    /// It plays, but ffmpeg would do it better.
    pub better_elsewhere: bool,
    /// Drop what comes before this, s.
    from: Option<f64>,
    samples: Vec<f32>,
    ticket: Ticket,
    /// To open it again.
    file: File,
    extension: String,
    /// Symphonia's MP4 reader can't go back once it has met the end.
    must_reopen: bool,
}

impl Own {
    fn open(file: File, extension: String, ticket: &Ticket) -> Result<Self, Trouble> {
        let size = file.metadata()?.len();
        let start = after_tags(&file, size)?;
        let noted = has_note(&file, start);
        let budget = Arc::new(AtomicU64::new(OPENING_BYTES));
        let part = Part { file: file.try_clone()?, start, size: size - start, at: 0, ticket: ticket.clone(), budget: budget.clone() };
        let mut hint = Hint::new();
        hint.with_extension(&extension);
        let stream = MediaSourceStream::new(Box::new(part), Default::default());
        let format = symphonia::default::get_probe().probe(&hint, stream, FormatOptions::default(), MetadataOptions::default()).map_err(|e| match e {
            // What it says of files that it doesn't recognise.
            Error::IoError(e) if e.kind() == ErrorKind::UnexpectedEof => Trouble::Unknown,
            e => e.into(),
        })?;
        let id = format.format_info().format;
        let track = format.default_track(TrackType::Audio).ok_or(Trouble::Unknown)?;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or(Trouble::Unknown)?;
        let mut estimated = id == FORMAT_ID_ADTS || (id == FORMAT_ID_MP3 && !noted);
        // With only a guess of the length, nothing may be cut off there.
        let options = AudioDecoderOptions::default().gapless(!estimated);
        let decoder = symphonia::default::get_codecs().make_audio_decoder(params, &options)?;

        let rate = params.sample_rate.filter(|r| *r > 0);
        let mut seconds = match (track.num_frames, track.duration, track.time_base) {
            (Some(n), _, _) if rate.is_some() => Some(n as f64 / rate.unwrap_or(1) as f64),
            (_, Some(d), Some(b)) => i64::try_from(d.get()).ok().and_then(|d| b.calc_time(d.into())).map(|t| t.as_secs_f64()),
            _ => None,
        };
        if (id == FORMAT_ID_WAVE || id == FORMAT_ID_AIFF)
            && let (Some(rate), Some(bits), Some(channels)) = (rate, params.bits_per_coded_sample.or(params.bits_per_sample), &params.channels)
        {
            // The header of a recording that was cut off can say anything.
            let most = size as f64 * 8.0 / (bits.max(1) as f64 * channels.count().max(1) as f64 * rate as f64);
            if seconds.is_none_or(|s| s > most) {
                (seconds, estimated) = (Some(most), true);
            }
        }
        let length = seconds.filter(|s| s.is_finite() && *s > 0.0).map(|seconds| Length { seconds, estimated });
        // Half the rate of what it should be: the upper half of the sound is kept apart (HE-AAC),
        // and Symphonia doesn't add it.
        let better_elsewhere = params.codec == CODEC_ID_AAC && rate.is_some_and(|r| r <= 24_000);
        let (track, base) = (track.id, track.time_base);
        budget.store(u64::MAX, SeqCst);
        Ok(Self { format, decoder, options, track, base, length, better_elsewhere, from: None, samples: Vec::new(), ticket: ticket.clone(), file, extension, must_reopen: false })
    }

    fn read(&mut self, out: &mut Vec<Frame>) -> Result<Got, Trouble> {
        let mut failures = 0;
        while failures < PATIENCE {
            if self.ticket.void() {
                return Err(Trouble::Cancelled);
            }
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(self.end()),
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => return Ok(self.end()),
                Err(Error::ResetRequired) => {
                    // Another recording follows in the same file.
                    self.follow()?;
                    failures += 1;
                    continue;
                }
                Err(Error::DecodeError(_)) => {
                    failures += 1;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if packet.track_id != self.track {
                continue;
            }
            let sound = match self.decoder.decode(&packet) {
                Ok(s) if s.frames() > 0 => s,
                Ok(_) | Err(Error::DecodeError(_) | Error::IoError(_)) => {
                    // The next one may be whole.
                    failures += 1;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let rate = sound.spec().rate();
            if !(1000..=768_000).contains(&rate) {
                return Err(Trouble::Damaged);
            }
            let mut skip = 0;
            if let (Some(from), Some(base)) = (self.from, self.base) {
                let trimmed = if self.options.gapless { packet.trim_start.get() as f64 / rate as f64 } else { 0.0 };
                let start = base.calc_time(packet.pts).map_or(from, |t| t.as_secs_f64()) + trimmed;
                skip = ((from - start) * rate as f64).round().max(0.0) as usize;
                if skip >= sound.frames() {
                    continue;
                }
            }
            self.from = None;
            let weights = weights(sound.spec().channels());
            sound.copy_to_vec_interleaved(&mut self.samples);
            out.extend(self.samples.chunks_exact(weights.len().max(1)).skip(skip).map(|s| mix(s, &weights)));
            return Ok(Got::Sound(rate));
        }
        Err(Trouble::Damaged)
    }

    fn end(&mut self) -> Got {
        self.must_reopen = self.format.format_info().format == FORMAT_ID_ISOMP4;
        Got::End
    }

    fn follow(&mut self) -> Result<(), Trouble> {
        let track = self.format.default_track(TrackType::Audio).ok_or(Trouble::Unknown)?;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or(Trouble::Unknown)?;
        self.decoder = symphonia::default::get_codecs().make_audio_decoder(params, &self.options)?;
        (self.track, self.base) = (track.id, track.time_base);
        Ok(())
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Trouble> {
        if self.length.is_some_and(|l| !l.estimated && seconds >= l.seconds) {
            return Err(Trouble::PastEnd);
        }
        if self.must_reopen {
            *self = Self::open(self.file.try_clone()?, std::mem::take(&mut self.extension), &self.ticket)?;
        }
        let time = Time::try_from_secs_f64((seconds - RUN_UP).max(0.0)).ok_or(Trouble::PastEnd)?;
        self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) })?;
        self.decoder.reset();
        self.from = Some(seconds);
        Ok(())
    }
}

/// How much of each channel goes to the left and to the right. Front left and right are full, the
/// centre goes to both and the others to their side, at -3 dB each; then all is turned down so
/// that it can't get too loud. The bass channel is left out, as usual.
fn weights(channels: &Channels) -> Vec<Frame> {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let count = channels.count();
    let usual = [[1.0, 0.0], [0.0, 1.0], [HALF, HALF], [0.0, 0.0], [HALF, 0.0], [0.0, HALF], [HALF, 0.0], [0.0, HALF]];
    let mut all: Vec<Frame> = match channels {
        _ if count == 1 => vec![[1.0, 1.0]],
        Channels::Positioned(p) => p
            .iter()
            .map(|p| match p {
                Position::FRONT_LEFT => [1.0, 0.0],
                Position::FRONT_RIGHT => [0.0, 1.0],
                Position::LFE1 | Position::LFE2 => [0.0, 0.0],
                p if LEFT.contains(p) => [HALF, 0.0],
                p if RIGHT.contains(p) => [0.0, HALF],
                _ => [HALF, HALF],
            })
            .collect(),
        // Without names, the usual order: that of WAV files.
        _ => (0..count).map(|i| usual.get(i).copied().unwrap_or_default()).collect(),
    };
    let loudest = (0..2).map(|side| all.iter().map(|w| w[side]).sum::<f32>()).fold(1.0, f32::max);
    all.iter_mut().flatten().for_each(|w| *w /= loudest);
    all
}

const LEFT: Position = Position::REAR_LEFT
    .union(Position::SIDE_LEFT)
    .union(Position::FRONT_LEFT_CENTER)
    .union(Position::FRONT_LEFT_WIDE)
    .union(Position::TOP_FRONT_LEFT)
    .union(Position::TOP_REAR_LEFT)
    .union(Position::TOP_SIDE_LEFT)
    .union(Position::BOTTOM_FRONT_LEFT);
const RIGHT: Position = Position::REAR_RIGHT
    .union(Position::SIDE_RIGHT)
    .union(Position::FRONT_RIGHT_CENTER)
    .union(Position::FRONT_RIGHT_WIDE)
    .union(Position::TOP_FRONT_RIGHT)
    .union(Position::TOP_REAR_RIGHT)
    .union(Position::TOP_SIDE_RIGHT)
    .union(Position::BOTTOM_FRONT_RIGHT);

fn mix(samples: &[f32], weights: &[Frame]) -> Frame {
    let mut f = [0.0; 2];
    for (s, w) in samples.iter().zip(weights) {
        // A file with floats can hold anything.
        let s = if s.is_finite() { s.clamp(-8.0, 8.0) } else { 0.0 };
        f[0] += s * w[0];
        f[1] += s * w[1];
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_go_to_their_side() {
        let p = Position::FRONT_LEFT | Position::FRONT_RIGHT;
        assert_eq!(weights(&Channels::Positioned(p)), [[1.0, 0.0], [0.0, 1.0]]);
        for mono in [Channels::Positioned(Position::FRONT_LEFT), Channels::Positioned(Position::FRONT_CENTER), Channels::Discrete(1)] {
            assert_eq!(weights(&mono), [[1.0, 1.0]]);
        }
        let w = weights(&Channels::Positioned(p | Position::FRONT_CENTER | Position::LFE1 | Position::REAR_LEFT | Position::REAR_RIGHT));
        assert_eq!(w, weights(&Channels::Discrete(6)));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(w[0][0], 0.414) && near(w[2][0], 0.293) && w[2][0] == w[2][1] && w[3] == [0.0; 2] && w[4][1] == 0.0 && w[5][0] == 0.0);
        assert!(near(mix(&[1.0; 6], &w)[0], 1.0), "never too loud");
        assert_eq!(weights(&Channels::Discrete(12)).len(), 12);
        assert_eq!(mix(&[f32::NAN, 0.5], &[[1.0, 0.0], [0.0, 1.0]]), [0.0, 0.5]);
    }
}
