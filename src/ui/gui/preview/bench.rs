// SPDX-License-Identifier: GPL-3.0-or-later
//! A benchmark of the image previews, headless: what decoding each kind of file
//! costs on the decoding threads, how long until the picture shows, and what a
//! frame costs once it does, in each compare mode, for stills, GIFs, SVGs and
//! videos.
//!
//! ```sh
//! cargo test --release --bin approbo preview_bench -- --ignored --nocapture
//! ```
//!
//! `APPROBO_PREVIEW_BENCH=gif` runs only the fixtures whose name contains `gif`.
//! The GIF and the videos are made with ffmpeg, and skipped without it. The
//! numbers are medians in milliseconds, comparable only on the same machine.

use super::*;
use crate::ui::gui::headless::{self, context, median, ms, time};
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

/// Width the preview is given, as a hunk gives it.
const WIDTH: f32 = 1200.0;
/// Frames per warm measurement.
const FRAMES: usize = 40;

/// Two versions of a file.
struct Fixture {
    name: &'static str,
    old: Vec<u8>,
    new: Vec<u8>,
    svg: bool,
}

/// A deterministic noisy gradient, so the encoders can't squeeze it to nothing.
fn photo(w: u32, h: u32, shift: u32) -> RgbaImage {
    let mut seed: u32 = 0x1234_5678;
    RgbaImage::from_fn(w, h, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = (seed >> 24) as u8 / 8;
        let edited = shift > 0 && (w / 3..w / 2).contains(&x) && (h / 3..h / 2).contains(&y);
        let r = ((x * 255 / w) as u8).wrapping_add(n);
        let g = ((y * 255 / h) as u8).wrapping_add(n);
        let b = if edited { 255 } else { ((x + y) % 256) as u8 };
        image::Rgba([r, g, b, 255])
    })
}

fn encode(img: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    if format == ImageFormat::Jpeg {
        image::DynamicImage::ImageRgba8(img.clone())
            .into_rgb8()
            .write_to(&mut out, format)
            .unwrap();
    } else {
        img.write_to(&mut out, format).unwrap();
    }
    out.into_inner()
}

/// An SVG of `shapes` paths and circles, with a line of text when `text`.
fn svg(shapes: usize, text: bool, tint: u32) -> Vec<u8> {
    let mut s = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="600" viewBox="0 0 800 600">"#,
    );
    for i in 0..shapes {
        let (x, y) = ((i * 37) % 800, (i * 53) % 600);
        let c = (i as u32 * 2_654_435_761u32).wrapping_add(tint) & 0xff_ffff;
        if i % 2 == 0 {
            write!(
                s,
                r##"<circle cx="{x}" cy="{y}" r="{}" fill="#{c:06x}" opacity="0.6"/>"##,
                4 + i % 20
            )
            .unwrap();
        } else {
            write!(
                s,
                r##"<path d="M{x} {y} q 30 -40 60 0 t 60 0 l -20 40 z" stroke="#{c:06x}" stroke-width="2" fill="none"/>"##
            )
            .unwrap();
        }
    }
    if text {
        s.push_str(r#"<text x="20" y="40" font-size="28" font-family="sans-serif">Rendered with system fonts</text>"#);
    }
    s.push_str("</svg>");
    s.into_bytes()
}

/// `args` run through ffmpeg into `dir/name`, or `None` without ffmpeg.
fn ffmpeg(dir: &Path, name: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = dir.join(name);
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .args(args)
        .arg(&out)
        .status()
        .is_ok_and(|s| s.success());
    ok.then(|| std::fs::read(out).ok()).flatten()
}

/// Makes a fixture, or `None` when ffmpeg can't.
type Make<'a> = Box<dyn Fn() -> Option<Fixture> + 'a>;

/// The fixtures whose name contains `only`, made only when wanted.
fn fixtures(dir: &Path, only: &str) -> Vec<Fixture> {
    let still = |name, w, h, format| -> Make {
        Box::new(move || {
            Some(Fixture {
                name,
                old: encode(&photo(w, h, 0), format),
                new: encode(&photo(w, h, 1), format),
                svg: false,
            })
        })
    };
    let drawing = |name, shapes, text| -> Make {
        Box::new(move || {
            Some(Fixture {
                name,
                old: svg(shapes, text, 0),
                new: svg(shapes, text, 7),
                svg: true,
            })
        })
    };
    let made = |name,
                ext: &'static str,
                a: &'static str,
                b: &'static str,
                args: &'static [&'static str]|
     -> Make {
        Box::new(move || {
            let run = |src: &str, file: &str| {
                let mut all = vec![src];
                all.extend_from_slice(args);
                ffmpeg(dir, file, &all)
            };
            Some(Fixture {
                name,
                old: run(a, &format!("old.{ext}"))?,
                new: run(b, &format!("new.{ext}"))?,
                svg: false,
            })
        })
    };
    let all: Vec<(&str, Make)> = vec![
        ("icon-png", still("icon-png", 64, 64, ImageFormat::Png)),
        (
            "photo-png",
            still("photo-png", 4032, 3024, ImageFormat::Png),
        ),
        (
            "photo-jpeg",
            still("photo-jpeg", 4032, 3024, ImageFormat::Jpeg),
        ),
        ("svg", drawing("svg", 400, false)),
        ("svg-heavy-text", drawing("svg-heavy-text", 8000, true)),
        (
            "gif-120-frames",
            made(
                "gif-120-frames",
                "gif",
                "testsrc=size=960x692:rate=15",
                "testsrc2=size=960x692:rate=15",
                // No palettegen: it holds every frame, and runs out of memory.
                &["-t", "8"],
            ),
        ),
        (
            "video-mp4",
            made(
                "video-mp4",
                "mp4",
                "testsrc=size=1280x720:rate=30",
                "testsrc2=size=1280x720:rate=30",
                &["-t", "6", "-pix_fmt", "yuv420p", "-c:v", "libx264"],
            ),
        ),
    ];
    all.into_iter()
        .filter(|(name, _)| name.contains(only))
        .filter_map(|(_, make)| make())
        .collect()
}

fn input(fx: &Fixture) -> Input<'_> {
    Input {
        fi: 0,
        old: &fx.old,
        new: &fx.new,
        svg: fx.svg,
    }
}

/// One frame of the preview.
fn frame(ctx: &egui::Context, inp: Input, t: f64) -> headless::Frame {
    let pal = Palette::GRAPHITE;
    headless::frame(ctx, t, |ui| {
        show(ui, inp, &pal, WIDTH);
    })
}

/// Frames until nothing is being decoded: the wall time it took.
fn until_ready(ctx: &egui::Context, inp: Input, t: &mut f64) -> f64 {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(120);
    loop {
        *t += 1.0 / 60.0;
        frame(ctx, inp, *t);
        if !busy(ctx) || Instant::now() > deadline {
            // One more, to draw what arrived.
            frame(ctx, inp, *t);
            return ms(start);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Frames until both versions have something to show (an animation's first
/// frame will do): the wall time it took.
fn until_shown(ctx: &egui::Context, inp: Input, t: &mut f64) -> f64 {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(120);
    let shared = cache(ctx);
    let shown = |b: &[u8]| {
        b.is_empty() || matches!(lock(&shared).images.peek(&key(b)), Some(Slot::Ready(_)))
    };
    loop {
        *t += 1.0 / 60.0;
        frame(ctx, inp, *t);
        if (shown(inp.old) && shown(inp.new)) || Instant::now() > deadline {
            return ms(start);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn set_mode(ctx: &egui::Context, inp: Input, mode: Mode) {
    let id = egui::Id::unique(("image_preview_view", inp.fi, inp.svg));
    ctx.data_mut(|d| {
        let mut v = d.get_temp::<View>(id).unwrap_or_else(|| View::new(0.0));
        v.mode = mode;
        d.insert_temp(id, v);
    });
}

/// Warm frames in `mode`: median update and tessellation, and the shortest
/// repaint an animation asked for.
fn warm(
    ctx: &egui::Context,
    inp: Input,
    mode: Mode,
    t: &mut f64,
) -> (f64, f64, Option<Duration>, usize) {
    set_mode(ctx, inp, mode);
    // A mode can need work of its own: the difference picture.
    until_ready(ctx, inp, t);
    let (mut up, mut te, mut after, mut tris) = (Vec::new(), Vec::new(), None, 0);
    for _ in 0..FRAMES {
        *t += 1.0 / 60.0;
        let f = frame(ctx, inp, *t);
        up.push(f.update);
        te.push(f.tess);
        after = after.or(f.after);
        tris = f.triangles;
    }
    (median(up), median(te), after, tris)
}

#[test]
#[ignore = "a benchmark: run with --release --ignored --nocapture"]
fn preview_bench() {
    let only = std::env::var("APPROBO_PREVIEW_BENCH").unwrap_or_default();
    let dir = tempfile::tempdir().unwrap();
    // Videos only draw with `[preview] video` on.
    let before = config::current();
    config::set(PreviewConfig {
        video: true,
        ..before.clone()
    });
    let mut report = String::new();
    let line = |report: &mut String, label: &str, v: f64| {
        writeln!(report, "  {label:<34} {v:>9.3} ms").unwrap();
    };
    for fx in &fixtures(dir.path(), &only) {
        let inp = input(fx);
        writeln!(
            report,
            "\n{} — {} KB -> {} KB",
            fx.name,
            fx.old.len() / 1024,
            fx.new.len() / 1024
        )
        .unwrap();

        // What a frame asks of the file before drawing anything.
        let cfg = settings();
        line(
            &mut report,
            "side() x2 (every frame)",
            time(FRAMES, || {
                std::hint::black_box(side(&fx.old, cfg.max_bytes(), fx.svg));
                std::hint::black_box(side(&fx.new, cfg.max_bytes(), fx.svg));
            }),
        );
        if fx.svg {
            line(
                &mut report,
                "svg_size x2 (every frame, diff.rs)",
                time(FRAMES, || {
                    std::hint::black_box(crate::preview::render::svg_size(&fx.old));
                    std::hint::black_box(crate::preview::render::svg_size(&fx.new));
                }),
            );
        }
        let is_video = video::is_video(&fx.new);
        if is_video {
            let on = config::current();
            config::set(PreviewConfig {
                ffmpeg: Some("ffmpeg-not-installed".into()),
                ..on.clone()
            });
            line(
                &mut report,
                "video::tools(), no ffmpeg (every frame)",
                time(FRAMES, || {
                    std::hint::black_box(video::tools());
                }),
            );
            config::set(on);
            line(
                &mut report,
                "video::tools() (every frame)",
                time(FRAMES, || {
                    std::hint::black_box(video::tools());
                }),
            );
        }

        // The decoding threads' work, timed here on this thread.
        let ctx = context();
        if is_video {
            let start = Instant::now();
            let s = strip(&ctx, &fx.new, Some(&fx.old));
            line(&mut report, "strip (ffprobe + 5 frames)", ms(start));
            assert!(s.is_ok(), "{:?}", s.err());
        } else {
            let runs = 3;
            line(
                &mut report,
                "decode (one version)",
                time(runs, || {
                    std::hint::black_box(decode(&ctx, &fx.new).unwrap());
                }),
            );
            let img = still(&fx.new).unwrap();
            line(
                &mut report,
                "  still: decode or rasterise",
                time(runs, || {
                    std::hint::black_box(still(&fx.new).unwrap());
                }),
            );
            line(
                &mut report,
                "  shrink",
                time(runs, || {
                    std::hint::black_box(shrink(img.clone(), MAX_SIDE));
                }),
            );
            let small = shrink(img.clone(), MAX_SIDE);
            line(
                &mut report,
                "  upload",
                time(runs, || {
                    let _ = std::hint::black_box(upload(&ctx, &small));
                }),
            );
            let animated = decode(&ctx, &fx.new).unwrap();
            if animated.animated() {
                line(
                    &mut report,
                    "  shrink one frame, x frames kept",
                    time(runs, || {
                        std::hint::black_box(shrink(img.clone(), ANIM_SIDE));
                    }) * animated.frames.len() as f64,
                );
                writeln!(
                    report,
                    "  {:<34} {:>9} frames{}",
                    "frames kept",
                    animated.frames.len(),
                    if animated.truncated {
                        ", truncated"
                    } else {
                        ""
                    }
                )
                .unwrap();
            } else if !fx.old.is_empty() {
                line(
                    &mut report,
                    "difference (both versions)",
                    time(runs, || {
                        std::hint::black_box(difference(&ctx, &fx.old, &fx.new).ok());
                    }),
                );
            }
        }

        // Through the view, in a context of its own so the caches start cold.
        let ctx = context();
        let mut t = 0.0;
        let start = Instant::now();
        frame(&ctx, inp, t);
        line(&mut report, "first frame", ms(start));
        if !is_video {
            line(
                &mut report,
                "until the picture shows",
                until_shown(&ctx, inp, &mut t),
            );
        }
        line(
            &mut report,
            "until everything's decoded",
            until_ready(&ctx, inp, &mut t),
        );
        let modes: &[(&str, Mode)] = if is_video {
            &[("strip", Mode::SideBySide)]
        } else {
            &[
                ("side by side", Mode::SideBySide),
                ("swipe", Mode::Swipe),
                ("onion", Mode::Onion),
                ("difference", Mode::Difference),
            ]
        };
        for &(label, mode) in modes {
            let (up, te, after, tris) = warm(&ctx, inp, mode, &mut t);
            line(&mut report, &format!("{label}: warm update"), up);
            line(&mut report, &format!("{label}: warm tessellate"), te);
            writeln!(report, "  {:<34} {tris:>9}", format!("{label}: triangles")).unwrap();
            if let Some(a) = after {
                writeln!(
                    report,
                    "  {:<34} {:>9} ms",
                    format!("{label}: next frame in"),
                    a.as_millis()
                )
                .unwrap();
            }
        }
    }
    config::set(before);
    println!("{report}");
}
