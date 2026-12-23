//! What a video file is, from what ffprobe says about it.

use serde_json::Value;

/// A frame rate, or another number that is a fraction.
pub type Ratio = (u32, u32);

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Its number in the file.
    pub stream: u32,
    pub codec: String,
    /// As it is seen: upright, with square pixels.
    pub size: (u32, u32),
    pub nominal: Ratio,
    pub average: Ratio,
    pub interlaced: bool,
    pub transfer: String,
    pub matrix: String,
    pub rgb: bool,
}

impl Picture {
    pub fn hdr(&self) -> bool {
        matches!(self.transfer.as_str(), "smpte2084" | "arib-std-b67")
    }

    pub fn side(&self) -> u32 {
        self.size.0.min(self.size.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub stream: u32,
    pub channels: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub picture: Option<Picture>,
    /// The main one first.
    pub sound: Vec<Track>,
    /// Number and codec.
    pub subtitles: Vec<(u32, String)>,
    pub seconds: Option<f64>,
    pub bytes: u64,
    /// Names of the tags that say where it was taken.
    pub places: Vec<String>,
}

pub fn ratio(v: f64, r: Ratio) -> f64 {
    if r.1 == 0 { v } else { f64::from(r.0) / f64::from(r.1) }
}

fn fraction(v: &Value) -> Ratio {
    let two = v.as_str().and_then(|s| s.split_once(['/', ':'])).and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    two.filter(|r: &Ratio| r.0 > 0 && r.1 > 0).unwrap_or((0, 0))
}

/// It writes some numbers as text.
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n| n.is_finite())
}

fn places(tags: &Value) -> impl Iterator<Item = String> + '_ {
    let place = |k: &&String| {
        let k = k.to_lowercase();
        ["location", "gps", "xyz", "latitude", "longitude", "geo"].iter().any(|p| k.contains(p))
    };
    tags.as_object().into_iter().flat_map(|t| t.keys()).filter(place).cloned()
}

impl Facts {
    /// From `-show_format -show_streams -of json`. None: there is neither picture nor sound in it.
    pub fn read(json: &str, bytes: u64) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        let streams = v["streams"].as_array()?;
        let is = |s: &Value, flag: &str| s["disposition"][flag].as_i64() == Some(1);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let index = |s: &Value| s["index"].as_u64().unwrap_or(0) as u32;
        // A cover is a picture, too.
        let videos: Vec<&Value> = streams.iter().filter(|s| s["codec_type"] == "video" && s["codec_name"].is_string() && s["width"].as_u64().unwrap_or(0) > 0 && !is(s, "attached_pic")).collect();
        let main = videos.iter().find(|s| is(s, "default")).or(videos.first());
        let picture = main.map(|s| {
            let (mut w, mut h) = (s["width"].as_f64().unwrap_or(1.0), s["height"].as_f64().unwrap_or(1.0).max(1.0));
            let pixel = ratio(1.0, fraction(&s["sample_aspect_ratio"]));
            if (0.05..20.0).contains(&pixel) {
                w *= pixel;
            }
            let turned = s["side_data_list"].as_array().into_iter().flatten().find_map(|d| number(&d["rotation"])).unwrap_or(0.0);
            if (turned / 90.0).round() as i64 % 2 != 0 {
                std::mem::swap(&mut w, &mut h);
            }
            let format = text(&s["pix_fmt"]);
            Picture {
                stream: index(s),
                codec: text(&s["codec_name"]),
                size: ((w.round() as u32).max(1), (h.round() as u32).max(1)),
                nominal: fraction(&s["r_frame_rate"]),
                average: fraction(&s["avg_frame_rate"]),
                interlaced: matches!(s["field_order"].as_str(), Some("tt" | "bb" | "tb" | "bt")),
                transfer: text(&s["color_transfer"]),
                matrix: text(&s["color_space"]),
                rgb: ["rgb", "bgr", "gbr", "argb", "abgr", "0rgb", "0bgr", "pal8", "x2rgb", "x2bgr"].iter().any(|p| format.starts_with(p)),
            }
        });
        // One that nothing can decode has no rate.
        let mut sounds: Vec<&Value> = streams.iter().filter(|s| s["codec_type"] == "audio" && s["codec_name"].is_string() && number(&s["sample_rate"]).unwrap_or(0.0) > 0.0).collect();
        sounds.sort_by_key(|s| !is(s, "default"));
        let sound: Vec<Track> = sounds.iter().map(|s| Track { stream: index(s), channels: s["channels"].as_u64().unwrap_or(2).max(1) as u32 }).collect();
        if picture.is_none() && sound.is_empty() {
            return None;
        }
        let length = |v: &Value| number(&v["duration"]).filter(|d| *d > 0.0);
        Some(Self {
            seconds: length(&v["format"]).or_else(|| main.and_then(|s| length(s))),
            subtitles: streams.iter().filter(|s| s["codec_type"] == "subtitle").map(|s| (index(s), text(&s["codec_name"]))).collect(),
            places: places(&v["format"]["tags"]).chain(streams.iter().flat_map(|s| places(&s["tags"]))).collect(),
            picture,
            sound,
            bytes,
        })
    }
}

pub fn codec_name(codec: &str) -> String {
    match codec {
        "h264" => "H.264".into(),
        "hevc" => "HEVC".into(),
        "mpeg4" => "MPEG-4".into(),
        "mpeg2video" => "MPEG-2".into(),
        "wmv3" | "vc1" => "WMV".into(),
        other => other.to_uppercase(),
    }
}

/// As a player shows it: "2:14".
pub fn length(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A phone's: upright, a little irregular, with a place.
    pub const PHONE: &str = r#"{"streams":[
        {"index":0,"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,"pix_fmt":"yuv420p10le","r_frame_rate":"30/1","avg_frame_rate":"2997/100",
         "color_transfer":"arib-std-b67","color_space":"bt2020nc","disposition":{"default":1},"side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}]},
        {"index":1,"codec_type":"audio","codec_name":"aac","sample_rate":"48000","channels":2,"disposition":{"default":0}},
        {"index":2,"codec_type":"audio","codec_name":"aac","sample_rate":"48000","channels":6,"disposition":{"default":1}},
        {"index":3,"codec_type":"audio","sample_rate":"0","channels":4},
        {"index":4,"codec_type":"video","codec_name":"mjpeg","width":300,"height":300,"disposition":{"attached_pic":1}},
        {"index":5,"codec_type":"subtitle","codec_name":"mov_text"}],
        "format":{"duration":"134.2","tags":{"com.apple.quicktime.location.ISO6709":"+1+1/","title":"x"}}}"#;

    #[test]
    fn a_phone_video_is_read_as_it_is_seen() {
        let f = Facts::read(PHONE, 1000).unwrap();
        let p = f.picture.as_ref().unwrap();
        assert_eq!((p.size, p.side(), p.hdr(), p.stream), ((2160, 3840), 2160, true, 0));
        assert_eq!(f.sound.iter().map(|t| t.stream).collect::<Vec<_>>(), [2, 1], "the main one first, without the one that nothing plays");
        assert_eq!((f.subtitles.len(), f.places.len(), f.seconds), (1, 1, Some(134.2)));
    }

    #[test]
    fn odd_files() {
        let wide = r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"mpeg2video","width":720,"height":576,"sample_aspect_ratio":"64:45","field_order":"tt","r_frame_rate":"25/1"}],"format":{}}"#;
        let f = Facts::read(wide, 1).unwrap();
        assert_eq!((f.picture.as_ref().unwrap().size, f.picture.as_ref().unwrap().interlaced, f.seconds), ((1024, 576), true, None));
        assert!(Facts::read(r#"{"streams":[],"format":{}}"#, 1).is_none() && Facts::read("what", 1).is_none());
        assert_eq!([length(134.2), length(59.6), length(3725.0)], ["2:14", "1:00", "1:02:05"]);
    }
}
