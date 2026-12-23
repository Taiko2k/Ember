//! What MPRIS players report, as plain data, and which of them get a bar. No D-Bus calls here.

use std::collections::HashMap;
use std::time::Duration;

use serde::Serialize;
use zbus::zvariant::{OwnedValue, Value};

pub const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Bars shown at once; more would sit too high to look at.
pub const MAX_BARS: usize = 3;
/// Longest text passed on from a player, in characters.
const MAX_TEXT: usize = 200;

/// A bus name that is a player of its own (`playerctld` only repeats another one).
pub fn is_player(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|n| !n.is_empty() && n != "playerctld")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

/// The `org.mpris.MediaPlayer2.Player` properties Underworld uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    pub status: Status,
    pub rate: f64,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub position_ms: u64,
    pub title: String,
    pub artist: String,
    /// 0: unknown, or a live stream.
    pub length_ms: u64,
    pub art_url: String,
    /// `mpris:trackid`, when it names a track.
    pub track_id: Option<String>,
    /// The process KDE's browser integration speaks for.
    pub speaks_for: Option<u32>,
}

type Map = HashMap<String, OwnedValue>;

/// Players disagree on number types; negative counts as 0.
fn number(v: &Value) -> Option<f64> {
    Some(match v {
        Value::I64(n) => *n as f64,
        Value::U64(n) => *n as f64,
        Value::I32(n) => *n as f64,
        Value::U32(n) => *n as f64,
        Value::F64(n) => *n,
        Value::Value(v) => return number(v),
        _ => return None,
    })
}

fn us_to_ms(v: Option<f64>) -> u64 {
    (v.unwrap_or(0.0).max(0.0) / 1000.0) as u64
}

/// One line of text: control characters become spaces.
fn clean(s: &str) -> String {
    s.trim().chars().take(MAX_TEXT).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// A string, an object path, or a list of strings joined with commas.
fn text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        Value::ObjectPath(p) => p.to_string(),
        Value::Array(a) => a.iter().map(text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Value(v) => text(v),
        _ => String::new(),
    }
}

pub fn parse(p: &Map) -> Props {
    let flag = |k: &str, missing: bool| match p.get(k).map(|v| &**v) {
        Some(Value::Bool(b)) => *b,
        _ => missing,
    };
    let status = match p.get("PlaybackStatus").map(|v| text(v)).as_deref() {
        Some("Playing") => Status::Playing,
        Some("Paused") => Status::Paused,
        _ => Status::Stopped,
    };
    let meta: Map = p.get("Metadata").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
    let get = |k: &str| meta.get(k).map(|v| text(v)).unwrap_or_default();
    let control = flag("CanControl", true);
    let length_ms = us_to_ms(meta.get("mpris:length").and_then(|v| number(v)));
    Props {
        status,
        rate: p.get("Rate").and_then(|v| number(v)).filter(|r| r.is_finite() && *r > 0.0).unwrap_or(1.0),
        can_play_pause: control && flag(if status == Status::Playing { "CanPause" } else { "CanPlay" }, true),
        can_next: control && flag("CanGoNext", true),
        can_previous: control && flag("CanGoPrevious", true),
        can_seek: control && length_ms > 0 && flag("CanSeek", false),
        position_ms: us_to_ms(p.get("Position").and_then(|v| number(v))),
        title: clean(&get("xesam:title")),
        artist: clean(&get("xesam:artist")),
        length_ms,
        art_url: get("mpris:artUrl"),
        track_id: Some(get("mpris:trackid")).filter(|t| t.starts_with('/') && !t.ends_with("/NoTrack")),
        speaks_for: meta.get("kde:pid").and_then(|v| number(v)).map(|n| n as u32),
    }
}

impl Props {
    /// Is this another track than `o`? (Some players keep one track id for everything.)
    pub fn other_track(&self, o: &Props) -> bool {
        (&self.track_id, &self.title, &self.artist) != (&o.track_id, &o.title, &o.artist)
    }

    /// The position `after` it was read.
    pub fn position(&self, after: Duration) -> u64 {
        let moved = if self.status == Status::Playing { after.as_secs_f64() * 1000.0 * self.rate } else { 0.0 };
        let at = self.position_ms + moved as u64;
        if self.length_ms > 0 { at.min(self.length_ms) } else { at }
    }
}

/// What decides whether a player gets a bar.
pub struct Candidate<'a> {
    /// The connection that owns the name (VLC takes two names on one).
    pub owner: &'a str,
    pub pid: Option<u32>,
    pub speaks_for: Option<u32>,
    /// Grows with each use: connecting, starting to play, a button press.
    pub last_used: u64,
}

/// Indices of the players that get a bar, in the order given (the order they connected): one per
/// player, the most recently used ones if there are too many.
pub fn choose(all: &[Candidate]) -> Vec<usize> {
    let mut kept: Vec<usize> = (0..all.len())
        .filter(|&i| {
            let c = &all[i];
            let twin = all[..i].iter().any(|o| o.owner == c.owner);
            // KDE's browser integration knows more than the browser's own player: keep that one.
            let covered = c.pid.is_some() && all.iter().any(|o| o.owner != c.owner && o.speaks_for == c.pid);
            !twin && !covered
        })
        .collect();
    kept.sort_by_key(|&i| std::cmp::Reverse(all[i].last_used));
    kept.truncate(MAX_BARS);
    kept.sort_unstable();
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map<const N: usize>(items: [(&str, Value<'static>); N]) -> Map {
        items.into_iter().map(|(k, v)| (k.to_string(), v.try_into().unwrap())).collect()
    }

    fn meta<const N: usize>(items: [(&'static str, Value<'static>); N]) -> Value<'static> {
        Value::from(HashMap::<&str, Value>::from(items))
    }

    #[test]
    fn full_and_odd_metadata() {
        let p = parse(&map([
            ("PlaybackStatus", "Playing".into()),
            ("CanSeek", true.into()),
            ("CanGoNext", false.into()),
            ("Position", 61_500_000i64.into()),
            ("Metadata", meta([
                ("xesam:title", " Harbour\nLights ".into()),
                ("xesam:artist", vec!["One", "Two"].into()),
                ("mpris:length", 242_000_000u64.into()),
                ("mpris:trackid", "/track/7".into()),
            ])),
        ]));
        assert_eq!((p.status, p.title.as_str(), p.artist.as_str()), (Status::Playing, "Harbour Lights", "One, Two"));
        assert_eq!((p.length_ms, p.position_ms), (242_000, 61_500));
        assert!(p.can_seek && p.can_play_pause && p.can_previous && !p.can_next);
        assert_eq!(p.track_id.as_deref(), Some("/track/7"));

        // Nothing loaded, an artist that is a plain string, a live stream.
        let empty = parse(&map([]));
        assert_eq!((empty.status, empty.title.as_str(), empty.rate), (Status::Stopped, "", 1.0));
        let live = parse(&map([("CanSeek", true.into()), ("Metadata", meta([("xesam:artist", "Radio".into()), ("mpris:length", (-1i64).into())]))]));
        assert_eq!(live.artist, "Radio");
        assert!(!live.can_seek, "no length, nothing to seek in");
        assert!(!parse(&map([("CanControl", false.into())])).can_play_pause);
    }

    #[test]
    fn position_follows_the_rate_and_stops_at_the_end() {
        let mut p = Props { status: Status::Playing, rate: 2.0, position_ms: 1000, length_ms: 6000, ..Default::default() };
        assert_eq!(p.position(Duration::from_secs(2)), 5000);
        assert_eq!(p.position(Duration::from_secs(9)), 6000);
        p.status = Status::Paused;
        assert_eq!(p.position(Duration::from_secs(9)), 1000);
    }

    #[test]
    fn names() {
        assert!(is_player("org.mpris.MediaPlayer2.vlc") && is_player("org.mpris.MediaPlayer2.firefox.instance_1_2"));
        assert!(!is_player("org.mpris.MediaPlayer2.playerctld") && !is_player("org.mpris.MediaPlayer2.") && !is_player("org.example"));
    }

    fn c(owner: &str, pid: u32, last_used: u64) -> Candidate<'_> {
        Candidate { owner, pid: Some(pid), speaks_for: None, last_used }
    }

    #[test]
    fn three_most_recent_in_connection_order() {
        assert!(choose(&[]).is_empty());
        let mut all = vec![c("a", 1, 5), c("b", 2, 1), c("c", 3, 9), c("d", 4, 7)];
        assert_eq!(choose(&all), [0, 2, 3]);
        all[1].last_used = 10;
        assert_eq!(choose(&all), [1, 2, 3], "b was used again, a is the oldest now");
    }

    #[test]
    fn one_bar_for_a_player_listed_twice() {
        assert_eq!(choose(&[c("a", 1, 1), c("a", 1, 2)]), [0], "two names on one connection");
        let kde = Candidate { speaks_for: Some(1), ..c("kde", 9, 1) };
        assert_eq!(choose(&[c("browser", 1, 5), kde]), [1]);
        assert_eq!(choose(&[c("browser", 1, 5), c("browser2", 1, 5)]), [0, 1], "same process, no proxy");
    }
}
