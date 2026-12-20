// SPDX-License-Identifier: GPL-3.0-or-later
//! Changed videos, when `[preview] video = true`: ffprobe says how long they
//! are, how big, and in what codec, for the binary hunk's summary line (in both
//! interfaces, and in the agent's feedback), and ffmpeg pulls a few frames out
//! for the window to show.
//!
//! It's off by default because it runs those tools on files the agent wrote.
//! Each run gets [`LIMIT`] and is killed after it; the file goes to the tools as
//! a temporary copy, and what they say is kept by the file's contents.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long ffprobe gets, and ffmpeg for all of a video's frames together.
pub const LIMIT: Duration = Duration::from_secs(10);

/// What ffprobe says about a video.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    pub secs: Option<f64>,
    pub dims: Option<(u32, u32)>,
    /// The video codec: `h264`.
    pub codec: Option<String>,
    pub fps: Option<f64>,
    /// The audio codec, when there's sound.
    pub audio: Option<String>,
}

#[cfg(any(feature = "gui", test))]
impl Probe {
    /// `12.4 s, 1920x1080, h264 30 fps, aac audio`, as far as it's known.
    #[cfg(test)]
    pub fn describe(&self) -> String {
        self.fields()
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// What [`describe`](Self::describe) says, field by field (length, size,
    /// codec and rate, sound), so two versions can be compared one field at a time.
    pub fn fields(&self) -> [Option<String>; 4] {
        let codec = match (&self.codec, self.fps) {
            (Some(c), Some(f)) => Some(format!("{c} {} fps", fps(f))),
            (Some(c), None) => Some(c.clone()),
            _ => None,
        };
        [
            self.secs.map(duration),
            self.dims.map(|(w, h)| format!("{w}x{h}")),
            codec,
            Some(match &self.audio {
                Some(a) => format!("{a} audio"),
                None => "no audio".into(),
            }),
        ]
    }
}

/// `12.4 s`, or `2:05` from a minute on.
pub fn duration(secs: f64) -> String {
    if secs < 60.0 {
        format!("{secs:.1} s")
    } else {
        let s = secs.round() as u64;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(any(feature = "gui", test))]
fn fps(f: f64) -> String {
    if (f - f.round()).abs() < 0.01 {
        format!("{}", f.round() as u64)
    } else {
        format!("{f:.2}")
    }
}

/// What can be said about one version of a file.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    /// Not a video, or video previews are off.
    Off,
    /// Video previews are on, but ffprobe isn't there.
    NoTools,
    Probed(Probe),
    Failed(String),
}

/// The formats ffprobe is asked about.
pub fn is_video(b: &[u8]) -> bool {
    super::sniff(b).is_some_and(|f| f.name.ends_with(" video"))
}

/// The two tools, found.
#[derive(Clone, Debug)]
pub struct Tools {
    // The terminal only probes.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// How long a search that didn't find the tools stands, so installing ffmpeg
/// while the window is open is noticed.
const MISSING_FOR: Duration = Duration::from_secs(10);

/// The last search for the tools: the `ffmpeg` setting it was for, when, and
/// what it found.
type Found = (Option<String>, Instant, Result<Tools, ()>);
static FOUND: Mutex<Option<Found>> = Mutex::new(None);

/// The tools `[preview]` points at, when video previews are on and they exist.
/// `Err(())` when they're on but the tools aren't there.
///
/// The window asks on every frame that draws a video, and looking through
/// `PATH` takes tens of milliseconds where it has many folders (WSL's Windows
/// ones are slow to look in), so the answer is kept: while the setting stays the
/// same, for good once found, and for [`MISSING_FOR`] when not.
pub fn tools() -> Option<Result<Tools, ()>> {
    let cfg = super::config::current();
    if !cfg.video {
        return None;
    }
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((setting, at, r)) = &*found
        && *setting == cfg.ffmpeg
        && (r.is_ok() || at.elapsed() < MISSING_FOR)
    {
        return Some(r.clone());
    }
    let r = search(cfg.ffmpeg.clone());
    *found = Some((cfg.ffmpeg, Instant::now(), r.clone()));
    Some(r)
}

/// Look for ffmpeg, at `setting` or on `PATH`, and ffprobe beside it.
fn search(setting: Option<String>) -> Result<Tools, ()> {
    let exe = std::env::consts::EXE_SUFFIX;
    let ffmpeg = PathBuf::from(setting.unwrap_or_else(|| format!("ffmpeg{exe}")));
    let ffprobe = match ffmpeg.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join(format!("ffprobe{exe}")),
        None => PathBuf::from(format!("ffprobe{exe}")),
    };
    let found = |p: &PathBuf| {
        if p.components().count() > 1 {
            p.is_file()
        } else {
            super::open::on_path(&p.to_string_lossy())
        }
    };
    if found(&ffmpeg) && found(&ffprobe) {
        Ok(Tools { ffmpeg, ffprobe })
    } else {
        Err(())
    }
}

/// What's known about `b`, probing it the first time it's asked about.
pub fn lookup(b: &[u8]) -> Seen {
    if !is_video(b) {
        return Seen::Off;
    }
    match tools() {
        None => Seen::Off,
        Some(Err(())) => Seen::NoTools,
        Some(Ok(t)) => match probe(&t, b) {
            Ok(p) => Seen::Probed(p),
            Err(e) => Seen::Failed(e),
        },
    }
}

/// Identifies a version's bytes: their length and hash.
type Key = (usize, u64);

fn key(b: &[u8]) -> Key {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    (
        b.len(),
        BuildHasherDefault::<DefaultHasher>::default().hash_one(b),
    )
}

static PROBES: LazyLock<Mutex<HashMap<Key, Result<Probe, String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What ffprobe says about `b`, kept by its contents.
pub fn probe(t: &Tools, b: &[u8]) -> Result<Probe, String> {
    let k = key(b);
    if let Some(p) = PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&k)
    {
        return p.clone();
    }
    let p = (|| {
        let file = temp(b)?;
        let out = run(
            Command::new(&t.ffprobe)
                .args(["-v", "error", "-print_format", "json"])
                .args(["-show_format", "-show_streams"])
                .arg(file.path()),
            LIMIT,
        )?;
        parse_probe(&out).ok_or_else(|| "ffprobe's answer couldn't be read".to_owned())
    })();
    PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(k, p.clone());
    p
}

fn parse_probe(json: &[u8]) -> Option<Probe> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let num = |x: Option<&serde_json::Value>| -> Option<f64> {
        let x = x?;
        x.as_f64().or_else(|| x.as_str()?.parse().ok())
    };
    let streams = v.get("streams").and_then(|s| s.as_array());
    let stream = |kind: &str| {
        streams.and_then(|s| {
            s.iter()
                .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some(kind))
        })
    };
    let codec = |s: Option<&serde_json::Value>| {
        s.and_then(|s| s.get("codec_name")?.as_str().map(str::to_owned))
    };
    let video = stream("video");
    let rate = |key: &str| {
        let r = video?.get(key)?.as_str()?;
        let (n, d) = r.split_once('/')?;
        let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
        (d > 0.0 && n > 0.0).then_some(n / d)
    };
    Some(Probe {
        secs: num(v.pointer("/format/duration")).or_else(|| num(video?.get("duration"))),
        dims: video.and_then(|s| {
            let d = |k| s.get(k)?.as_u64().and_then(|n| u32::try_from(n).ok());
            Some((d("width")?, d("height")?))
        }),
        codec: codec(video),
        fps: rate("avg_frame_rate").or_else(|| rate("r_frame_rate")),
        audio: codec(stream("audio")),
    })
}

#[cfg(any(feature = "gui", test))]
/// How wide frames are drawn at most; smaller videos keep their size.
const FRAME_W: u32 = 320;

#[cfg(any(feature = "gui", test))]
/// `n` moments spread over `span` seconds, the middle of each `n`th: a changed
/// video's two versions are sampled at the same moments, over the longer one.
pub fn times(span: Option<f64>, n: usize) -> Vec<f64> {
    match span.filter(|&s| s > 0.0) {
        Some(s) => (0..n).map(|i| s * (i as f64 + 0.5) / n as f64).collect(),
        None => vec![0.0],
    }
}

#[cfg(any(feature = "gui", test))]
/// A moment of a video, in seconds, and its frame as a PNG: `None` past its end.
pub type Frame = (f64, Option<Vec<u8>>);

#[cfg(any(feature = "gui", test))]
/// `b`'s frame at each of `times`, at most [`FRAME_W`] wide, taken with ffmpeg
/// within [`LIMIT`]: `None` for a moment past its end. Not kept: the window
/// keeps their textures.
pub fn frames(t: &Tools, b: &[u8], times: &[f64]) -> Result<Vec<Frame>, String> {
    let p = probe(t, b)?;
    let file = temp(b)?;
    let end = Instant::now() + LIMIT;
    let mut out = Vec::new();
    for &at in times {
        if p.secs.is_some_and(|s| at >= s) {
            out.push((at, None));
            continue;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let png = run(
            Command::new(&t.ffmpeg)
                .args(["-v", "error", "-nostdin", "-ss", &format!("{at:.3}"), "-i"])
                .arg(file.path())
                .args(["-frames:v", "1", "-an"])
                .args(["-vf", &format!("scale='min({FRAME_W},iw)':-2")])
                .args(["-f", "image2pipe", "-vcodec", "png", "-"]),
            left,
        )?;
        out.push((at, (!png.is_empty()).then_some(png)));
    }
    if out.iter().all(|f| f.1.is_none()) {
        return Err("ffmpeg found no frames".into());
    }
    Ok(out)
}

/// `b` in a temporary file, for tools that need to seek.
fn temp(b: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let fail = |e: std::io::Error| format!("couldn't write a temporary copy: {e}");
    let mut f = tempfile::Builder::new()
        .prefix("approbo-video-")
        .tempfile()
        .map_err(fail)?;
    f.write_all(b).map_err(fail)?;
    f.flush().map_err(fail)?;
    Ok(f)
}

/// Run `cmd`, returning its output, or its error once it fails or takes longer
/// than `limit` (then it's killed).
fn run(cmd: &mut Command, limit: Duration) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up behind the review.
        cmd.creation_flags(0x0800_0000);
    }
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run {name}: {e}"))?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut v);
            }
            v
        })
    };
    let out = drain(child.stdout.take().map(|r| Box::new(r) as _));
    let err = drain(child.stderr.take().map(|r| Box::new(r) as _));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} took longer than {} s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    };
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    if status.success() {
        Ok(out)
    } else {
        let msg = String::from_utf8_lossy(&err);
        let first = msg
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("failed");
        Err(format!("{name}: {first}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_ffprobe_says() {
        let json = br#"{"streams":[
            {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"avg_frame_rate":"30000/1001"},
            {"codec_type":"audio","codec_name":"aac"}],
            "format":{"duration":"12.400000"}}"#;
        let p = parse_probe(json).unwrap();
        assert_eq!(p.dims, Some((1920, 1080)));
        assert_eq!(p.describe(), "12.4 s, 1920x1080, h264 29.97 fps, aac audio");
        let p = parse_probe(br#"{"streams":[{"codec_type":"video","codec_name":"vp9","r_frame_rate":"25/1","avg_frame_rate":"0/0"}],"format":{"duration":"125"}}"#).unwrap();
        assert_eq!(p.describe(), "2:05, vp9 25 fps, no audio");
        assert!(parse_probe(b"nope").is_none());
    }

    #[test]
    fn slow_or_failing_tools_are_errors() {
        if cfg!(unix) {
            let e = run(Command::new("sleep").arg("5"), Duration::from_millis(100)).unwrap_err();
            assert!(e.contains("took longer"), "{e}");
            let e = run(
                Command::new("sh").args(["-c", "echo boom >&2; exit 3"]),
                LIMIT,
            )
            .unwrap_err();
            assert_eq!(e, "sh: boom");
            assert_eq!(run(Command::new("echo").arg("hi"), LIMIT).unwrap(), b"hi\n");
        }
        assert!(run(&mut Command::new("approbo-no-such-tool"), LIMIT).is_err());
    }

    /// A real video through the real tools, when they're installed.
    #[test]
    fn probes_and_takes_frames_with_ffmpeg() {
        let t = Tools {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
        };
        if !super::super::open::on_path("ffmpeg") || !super::super::open::on_path("ffprobe") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.mp4");
        let ok = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x360:rate=10",
            ])
            .args(["-t", "2", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return;
        }
        let b = std::fs::read(&path).unwrap();
        assert!(is_video(&b));
        let p = probe(&t, &b).unwrap();
        assert_eq!(p.dims, Some((640, 360)));
        assert!(p.secs.is_some_and(|s| (s - 2.0).abs() < 0.2), "{p:?}");
        let f = frames(&t, &b, &times(p.secs, 3)).unwrap();
        assert_eq!(f.len(), 3);
        assert!(f[0].1.as_ref().unwrap().starts_with(b"\x89PNG"));
        assert!(f[0].0 < f[1].0 && f[1].0 < f[2].0);
        // Moments past the end, when the other version is longer, have no frame.
        let f = frames(&t, &b, &times(Some(4.0), 4)).unwrap();
        assert!(f[0].1.is_some() && f[1].1.is_some());
        assert!(f[2].1.is_none() && f[3].1.is_none());
        assert!(probe(&t, b"\0\0\0\x18ftypisom-not-really").is_err());
    }
}
