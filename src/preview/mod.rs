// SPDX-License-Identifier: GPL-3.0-or-later
//! What a changed file is when it isn't text, and opening a file in the app the
//! system picks for it. Shared by both interfaces: a binary file's one hunk reads
//! the [`summary`], and `O` opens the file with [`open`]. The window also draws
//! changed images, as `[preview]` in config.toml ([`config`]) allows, and a
//! rendered view of SVG and Markdown files ([`render`]).

pub mod config;
pub mod lock;
pub mod notebook;
pub mod open;
pub mod render;
pub mod video;

/// What [`sniff`] recognized from a file's first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// What to call it: `"PNG image"`, `"PDF document"`.
    pub name: &'static str,
    /// Width and height in pixels, for the images whose header gives them.
    pub dims: Option<(u32, u32)>,
}

/// The format of `b`, from its magic bytes. `None` when nothing matched.
pub fn sniff(b: &[u8]) -> Option<Format> {
    let f = |name| Some(Format { name, dims: None });
    let at = |i: usize, sig: &[u8]| b.get(i..i + sig.len()) == Some(sig);
    if at(0, b"\x89PNG\r\n\x1a\n") {
        return Some(Format {
            name: "PNG image",
            dims: png_dims(b),
        });
    }
    if at(0, b"GIF87a") || at(0, b"GIF89a") {
        return Some(Format {
            name: "GIF image",
            dims: Some((u16_le(b, 6)?.into(), u16_le(b, 8)?.into())),
        });
    }
    if at(0, b"\xff\xd8\xff") {
        return Some(Format {
            name: "JPEG image",
            dims: jpeg_dims(b),
        });
    }
    if at(0, b"RIFF") {
        if at(8, b"WEBP") {
            return Some(Format {
                name: "WebP image",
                dims: webp_dims(b),
            });
        }
        if at(8, b"WAVE") {
            return f("WAV audio");
        }
        if at(8, b"AVI ") {
            return f("AVI video");
        }
    }
    if at(0, b"BM") && b.len() >= 26 {
        return Some(Format {
            name: "BMP image",
            dims: bmp_dims(b),
        });
    }
    if at(0, b"\0\0\x01\0") && b.len() >= 22 {
        return Some(Format {
            name: "ICO icon",
            dims: ico_dims(b),
        });
    }
    if at(0, b"II*\0") || at(0, b"MM\0*") {
        return f("TIFF image");
    }
    if at(4, b"ftyp") {
        return f(match b.get(8..12) {
            Some(b"qt  ") => "QuickTime video",
            Some(b"M4A " | b"M4B ") => "M4A audio",
            Some(b"avif" | b"avis") => "AVIF image",
            Some(b"heic" | b"heix" | b"mif1" | b"msf1") => "HEIC image",
            _ => "MP4 video",
        });
    }
    if at(0, b"\x1a\x45\xdf\xa3") {
        let head = &b[..b.len().min(64)];
        let webm = head.windows(4).any(|w| w == b"webm");
        return f(if webm { "WebM video" } else { "Matroska video" });
    }
    if at(0, b"ID3") || (b.len() >= 2 && b[0] == 0xff && b[1] & 0xe0 == 0xe0 && b[1] & 0x06 != 0) {
        return f("MP3 audio");
    }
    let rest: &[(&[u8], &str)] = &[
        (b"OggS", "Ogg media"),
        (b"fLaC", "FLAC audio"),
        (b"%PDF-", "PDF document"),
        (b"PK\x03\x04", "ZIP archive"),
        (b"PK\x05\x06", "ZIP archive"),
        (b"\x1f\x8b", "gzip archive"),
        (b"\x28\xb5\x2f\xfd", "zstd archive"),
        (b"\xfd7zXZ\0", "xz archive"),
        (b"7z\xbc\xaf\x27\x1c", "7z archive"),
        (b"\0asm", "WebAssembly module"),
        (b"wOFF", "WOFF font"),
        (b"wOF2", "WOFF2 font"),
        (b"OTTO", "OpenType font"),
        (b"\0\x01\0\0", "TrueType font"),
        (b"\x7fELF", "ELF executable"),
        (b"MZ", "Windows executable"),
        (b"\xcf\xfa\xed\xfe", "Mach-O executable"),
        (b"\xca\xfe\xba\xbe", "Mach-O or Java class file"),
        (b"SQLite format 3\0", "SQLite database"),
    ];
    rest.iter()
        .find(|(sig, _)| at(0, sig))
        .and_then(|(_, n)| f(n))
}

/// One line describing a changed binary file, for its hunk: the format, the
/// pixel size and the byte size, old -> new where they changed. An empty side is
/// a file that didn't exist (added or deleted), so only the other one is described.
///
/// With `[preview] video = true`, a video's size in pixels and its length come
/// from ffprobe ([`video`]).
pub fn summary(old: &[u8], new: &[u8]) -> String {
    summary_with(old, new, &video::lookup)
}

/// [`summary`], with `see` saying what's known about a video.
fn summary_with(old: &[u8], new: &[u8], see: &dyn Fn(&[u8]) -> video::Seen) -> String {
    use video::Seen;
    let (so, sn) = (see(old), see(new));
    let line = summary_line(old, new, &so, &sn);
    if so == Seen::NoTools || sn == Seen::NoTools {
        format!("{line} (install ffmpeg for its length and frames)")
    } else {
        line
    }
}

/// What ffprobe said, if it was asked and answered.
fn probed(s: &video::Seen) -> Option<&video::Probe> {
    match s {
        video::Seen::Probed(p) => Some(p),
        _ => None,
    }
}

fn summary_line(old: &[u8], new: &[u8], so: &video::Seen, sn: &video::Seen) -> String {
    match (old.is_empty(), new.is_empty()) {
        (true, true) => "empty file".into(),
        (true, false) => describe(new, sn),
        (false, true) => describe(old, so),
        (false, false) => {
            let (a, b) = (sniff(old), sniff(new));
            let name = |f: Option<Format>| f.map_or("binary file", |f| f.name);
            if name(a) != name(b) {
                return format!("{} -> {}", describe(old, so), describe(new, sn));
            }
            let mut parts = vec![name(a).to_owned()];
            let dims = |f: Option<Format>, s: &video::Seen| {
                f.and_then(|f| f.dims).or_else(|| probed(s)?.dims)
            };
            match (dims(a, so), dims(b, sn)) {
                (Some(x), Some(y)) if x == y => parts.push(dims_label(x)),
                (Some(x), Some(y)) => parts.push(format!("{} -> {}", dims_label(x), dims_label(y))),
                _ => {}
            }
            let secs = |s: &video::Seen| probed(s)?.secs.map(video::duration);
            match (secs(so), secs(sn)) {
                (Some(x), Some(y)) if x == y => parts.push(x),
                (Some(x), Some(y)) => parts.push(format!("{x} -> {y}")),
                _ => {}
            }
            // Sound gained or lost is easy to miss among the frames: say so.
            if let (Some(x), Some(y)) = (probed(so), probed(sn))
                && x.audio != y.audio
            {
                let sound = |a: &Option<String>| a.as_deref().map_or("no", |a| a).to_owned();
                parts.push(format!("{} -> {} audio", sound(&x.audio), sound(&y.audio)));
            }
            let (from, to) = (size(old.len()), size(new.len()));
            parts.push(if from == to && old.len() != new.len() {
                // Rounded to the same size: say by how much it changed.
                let (sign, d) = if new.len() > old.len() {
                    ('+', new.len() - old.len())
                } else {
                    ('-', old.len() - new.len())
                };
                format!("{from} -> {to} ({sign}{})", size(d))
            } else {
                format!("{from} -> {to}")
            });
            parts.join(", ")
        }
    }
}

/// `"PNG image, 512x512, 14.2 KB"`, or `"MP4 video, 1920x1080, 12.4 s, 3.1 MB"`.
fn describe(b: &[u8], s: &video::Seen) -> String {
    let f = sniff(b);
    let mut parts = vec![f.map_or("binary file", |f| f.name).to_owned()];
    let p = probed(s);
    parts.extend(
        f.and_then(|f| f.dims)
            .or(p.and_then(|p| p.dims))
            .map(dims_label),
    );
    parts.extend(p.and_then(|p| p.secs).map(video::duration));
    parts.push(size(b.len()));
    parts.join(", ")
}

fn dims_label((w, h): (u32, u32)) -> String {
    format!("{w}x{h}")
}

/// A byte count the way people read it: `"812 bytes"`, `"14.2 KB"`, `"3.1 MB"`.
pub fn size(n: usize) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} byte{}", if n == 1 { "" } else { "s" });
    }
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 999.95 && unit + 1 < UNITS.len() {
        v /= 1000.0;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

fn u16_le(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u16_be(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn u32_be(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn u24_le(b: &[u8], i: usize) -> Option<u32> {
    let s = b.get(i..i + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}

/// The first chunk of a PNG is always IHDR, which starts with the size.
fn png_dims(b: &[u8]) -> Option<(u32, u32)> {
    (b.get(12..16)? == b"IHDR").then_some(())?;
    Some((u32_be(b, 16)?, u32_be(b, 20)?))
}

/// The size is in the first start-of-frame segment, after any number of others.
fn jpeg_dims(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        // Segments start with 0xFF, possibly padded with more of them.
        while *b.get(i)? == 0xff && *b.get(i + 1)? == 0xff {
            i += 1;
        }
        (*b.get(i)? == 0xff).then_some(())?;
        let marker = *b.get(i + 1)?;
        let len = usize::from(u16_be(b, i + 2)?);
        // SOF0..SOF15, except DHT (C4), JPG (C8) and DAC (CC).
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let h = u16_be(b, i + 5)?;
            let w = u16_be(b, i + 7)?;
            return Some((w.into(), h.into()));
        }
        // Start of scan: the image data follows, and no size came before it.
        if marker == 0xda || len < 2 {
            return None;
        }
        i += 2 + len;
    }
}

fn webp_dims(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        // Lossy: a 14-bit width and height after the frame's start code.
        b"VP8 " => {
            (b.get(23..26)? == b"\x9d\x01\x2a").then_some(())?;
            Some((
                u32::from(u16_le(b, 26)? & 0x3fff),
                u32::from(u16_le(b, 28)? & 0x3fff),
            ))
        }
        // Lossless: width-1 and height-1, 14 bits each, after a signature byte.
        b"VP8L" => {
            (*b.get(20)? == 0x2f).then_some(())?;
            let bits = u32_le(b, 21)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        // Extended: the canvas size, width-1 and height-1 in 24 bits each.
        b"VP8X" => Some((u24_le(b, 24)? + 1, u24_le(b, 27)? + 1)),
        _ => None,
    }
}

fn bmp_dims(b: &[u8]) -> Option<(u32, u32)> {
    if u32_le(b, 14)? == 12 {
        // The old OS/2 header has 16-bit sizes.
        return Some((u16_le(b, 18)?.into(), u16_le(b, 20)?.into()));
    }
    // Height is negative for top-down bitmaps.
    let w = i32::from_le_bytes(b.get(18..22)?.try_into().ok()?);
    let h = i32::from_le_bytes(b.get(22..26)?.try_into().ok()?);
    Some((w.unsigned_abs(), h.unsigned_abs()))
}

/// An icon holds several images; this is the largest one's size. A 0 in the
/// directory means 256.
fn ico_dims(b: &[u8]) -> Option<(u32, u32)> {
    let count = usize::from(u16_le(b, 4)?);
    (0..count)
        .map_while(|i| {
            let e = b.get(6 + 16 * i..8 + 16 * i)?;
            let side = |v: u8| if v == 0 { 256 } else { u32::from(v) };
            Some((side(e[0]), side(e[1])))
        })
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b.extend([8, 6, 0, 0, 0]);
        b
    }

    fn dims(b: &[u8]) -> Option<(u32, u32)> {
        sniff(b).and_then(|f| f.dims)
    }

    #[test]
    fn reads_image_sizes_from_headers() {
        assert_eq!(sniff(&png(512, 256)).map(|f| f.name), Some("PNG image"));
        assert_eq!(dims(&png(512, 256)), Some((512, 256)));

        let gif = b"GIF89a\x40\x01\xf0\x00\0\0\0";
        assert_eq!(dims(gif), Some((320, 240)));

        // SOI, an APP0 segment to skip, then SOF0 with height 480, width 640.
        let mut jpeg = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0".to_vec();
        jpeg.extend(b"\xff\xc0\0\x11\x08\x01\xe0\x02\x80\x03");
        assert_eq!(dims(&jpeg), Some((640, 480)));
        // Image data before any frame header: no size.
        assert_eq!(dims(b"\xff\xd8\xff\xda\0\x02"), None);

        let mut lossy = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a".to_vec();
        lossy.extend(800u16.to_le_bytes());
        lossy.extend(600u16.to_le_bytes());
        assert_eq!(dims(&lossy), Some((800, 600)));

        let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        lossless.extend((99u32 | 49 << 14).to_le_bytes());
        assert_eq!(dims(&lossless), Some((100, 50)));

        let mut extended = b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0\0\0\0".to_vec();
        extended.extend([0xff, 0x03, 0, 0xc7, 0, 0]);
        assert_eq!(dims(&extended), Some((1024, 200)));

        let mut bmp = b"BM".to_vec();
        bmp.extend([0; 12]);
        bmp.extend(40u32.to_le_bytes());
        bmp.extend(64i32.to_le_bytes());
        bmp.extend((-32i32).to_le_bytes());
        assert_eq!(dims(&bmp), Some((64, 32)));

        // Two icons, 16x16 and 256x256 (written as 0).
        let mut ico = b"\0\0\x01\0\x02\0".to_vec();
        ico.extend([16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        ico.extend([0, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(dims(&ico), Some((256, 256)));
    }

    #[test]
    fn names_other_formats() {
        let name = |b: &[u8]| sniff(b).map(|f| f.name);
        assert_eq!(name(b"%PDF-1.7\n"), Some("PDF document"));
        assert_eq!(name(b"\0\0\0\x18ftypisom\0\0\0\0"), Some("MP4 video"));
        assert_eq!(name(b"\0\0\0\x14ftypqt  \0\0\0\0"), Some("QuickTime video"));
        assert_eq!(name(b"\0\0\0\x1cftypavif\0\0\0\0"), Some("AVIF image"));
        assert_eq!(
            name(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm"),
            Some("WebM video")
        );
        assert_eq!(name(b"\x1a\x45\xdf\xa3\x01"), Some("Matroska video"));
        assert_eq!(name(b"ID3\x04\0"), Some("MP3 audio"));
        assert_eq!(name(b"PK\x03\x04\x14\0"), Some("ZIP archive"));
        assert_eq!(name(b"\0asm\x01\0\0\0"), Some("WebAssembly module"));
        assert_eq!(name(b"SQLite format 3\0"), Some("SQLite database"));
        assert_eq!(name(b"\0\0\0\0garbage"), None);
        assert_eq!(name(b""), None);
        // Cut short: recognized, but with no size.
        assert_eq!(sniff(&png(1, 1)[..12]).map(|f| f.dims), Some(None));
    }

    #[test]
    fn video_summaries_use_what_ffprobe_says() {
        use video::{Probe, Seen};
        let mp4 = |n: u8| {
            let mut b = b"\0\0\0\x18ftypisom\0\0\0\0".to_vec();
            b.resize(2000 + usize::from(n) * 1000, n);
            b
        };
        let (old, new) = (mp4(1), mp4(2));
        let probe = |b: &[u8]| {
            Seen::Probed(Probe {
                secs: Some(if b.len() > 3000 { 8.0 } else { 12.4 }),
                dims: Some((1920, 1080)),
                ..Probe::default()
            })
        };
        assert_eq!(
            summary_with(&old, &new, &probe),
            "MP4 video, 1920x1080, 12.4 s -> 8.0 s, 3.0 KB -> 4.0 KB"
        );
        assert_eq!(
            summary_with(&[], &new, &probe),
            "MP4 video, 1920x1080, 8.0 s, 4.0 KB"
        );
        assert_eq!(
            summary_with(&old, &new, &|_| Seen::NoTools),
            "MP4 video, 3.0 KB -> 4.0 KB (install ffmpeg for its length and frames)"
        );
        // Sound lost is said outright.
        let quiet = |b: &[u8]| {
            Seen::Probed(Probe {
                audio: (b.len() <= 3000).then(|| "aac".into()),
                ..Probe::default()
            })
        };
        assert_eq!(
            summary_with(&old, &new, &quiet),
            "MP4 video, aac -> no audio, 3.0 KB -> 4.0 KB"
        );
        // Off, or ffprobe failing, leaves the plain summary.
        assert_eq!(summary(&old, &new), "MP4 video, 3.0 KB -> 4.0 KB");
        assert_eq!(
            summary_with(&old, &new, &|_| Seen::Failed("x".into())),
            "MP4 video, 3.0 KB -> 4.0 KB"
        );
    }

    #[test]
    fn summary_describes_what_changed() {
        let (a, b) = (png(512, 512), png(640, 480));
        let mut a_big = a.clone();
        a_big.resize(14_200, 0);
        assert_eq!(
            summary(&a_big, &b),
            "PNG image, 512x512 -> 640x480, 14.2 KB -> 29 bytes"
        );
        let mut same = a.clone();
        same.push(0);
        assert_eq!(
            summary(&a, &same),
            "PNG image, 512x512, 29 bytes -> 30 bytes"
        );
        let mut big = a.clone();
        big.resize(136_700, 0);
        let mut bigger = big.clone();
        bigger.resize(136_740, 0);
        assert_eq!(
            summary(&big, &bigger),
            "PNG image, 512x512, 136.7 KB -> 136.7 KB (+40 bytes)"
        );
        assert_eq!(
            summary(&bigger, &big),
            "PNG image, 512x512, 136.7 KB -> 136.7 KB (-40 bytes)"
        );
        bigger.resize(137_000, 0);
        assert_eq!(
            summary(&big, &bigger),
            "PNG image, 512x512, 136.7 KB -> 137.0 KB"
        );
        assert_eq!(summary(&[], &b), "PNG image, 640x480, 29 bytes");
        assert_eq!(summary(&b, &[]), "PNG image, 640x480, 29 bytes");
        assert_eq!(
            summary(&b, b"%PDF-1.7"),
            "PNG image, 640x480, 29 bytes -> PDF document, 8 bytes"
        );
        assert_eq!(
            summary(b"\0\x01\x02", b"\0\x01"),
            "binary file, 3 bytes -> 2 bytes"
        );
    }

    #[test]
    fn sizes_read_like_people_write_them() {
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1000), "1.0 KB");
        assert_eq!(size(14_249), "14.2 KB");
        assert_eq!(size(999_999), "1.0 MB");
        assert_eq!(size(3_100_000), "3.1 MB");
    }
}
