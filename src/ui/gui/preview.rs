// SPDX-License-Identifier: GPL-3.0-or-later
//! Changed images, drawn inside their binary-file hunk: the two versions side by
//! side, or over each other with a swipe, an onion skin or a difference view.
//! GIFs and animated WebPs play, both versions on the same clock. An SVG's
//! rendered view (`P`) draws through here too, rasterised with resvg.
//!
//! Decoding happens on one background thread, only for the hunks being drawn,
//! and the textures are kept for the last few dozen images. The space a preview
//! takes comes from the sizes in the files' headers, so it doesn't change when
//! the decoded image arrives.

use super::theme::Palette;
use super::widgets::toggle_button;
use crate::preview::config::{self, PreviewConfig};
use crate::preview::{self as summary, sniff, video};
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, TextureHandle,
    TextureOptions, Vec2, pos2, vec2,
};
use image::{AnimationDecoder, ImageDecoder, ImageFormat, RgbaImage};
use lru::LruCache;
use std::io::Cursor;
use std::num::NonZeroUsize;
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};

/// A file's two versions: a binary file's for its hunk, or an SVG's for its
/// rendered view.
#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub fi: usize,
    pub old: &'a [u8],
    pub new: &'a [u8],
    /// The rendered view of an SVG, which the reviewer opened: it shows even
    /// with `[preview] images` off.
    pub svg: bool,
}

/// Decoded images are shrunk to this many pixels on their longer side.
const MAX_SIDE: u32 = 2048;
/// SVGs are drawn at least this many pixels on their longer side.
const SVG_SIDE: u32 = 1024;
/// Animation frames are shrunk further, about to the size they're drawn at,
/// since there are many of them: a 960x692 GIF keeps 180-odd frames this way.
const ANIM_SIDE: u32 = 640;
/// An animation stops decoding after this many frames…
const MAX_FRAMES: usize = 500;
/// …or once its frames hold this many pixels.
const FRAME_PIXELS: u64 = 64_000_000;
/// The tallest a preview is drawn.
const MAX_H: f32 = 420.0;
/// Icons and other tiny images are drawn at least this big, pixels kept sharp.
const MIN_SIDE: f32 = 96.0;
/// Images and differences kept decoded…
const KEEP_IMAGES: usize = 24;
const KEEP_DIFFS: usize = 8;
/// …as long as the images hold no more pixels than this, about 512 MB of
/// textures. The least recently drawn go first.
const KEEP_PIXELS: u64 = 128_000_000;

fn settings() -> PreviewConfig {
    config::current()
}

/// Which formats the window decodes: the ones `sniff` reads a size for.
const DECODABLE: &[&str] = &[
    "PNG image",
    "JPEG image",
    "GIF image",
    "WebP image",
    "BMP image",
    "ICO icon",
];

/// Identifies a version's bytes in the cache. The bytes of a loaded file don't
/// change, so where they are, how many there are and a sample of them is enough,
/// without hashing megabytes on every frame.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Key {
    at: usize,
    len: usize,
    sample: u64,
}

fn key(b: &[u8]) -> Key {
    // FNV-1a over the first and last 256 bytes.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let tail = b.len().saturating_sub(256).max(256.min(b.len()));
    for &x in b[..256.min(b.len())].iter().chain(&b[tail..]) {
        h = (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3);
    }
    Key {
        at: b.as_ptr() as usize,
        len: b.len(),
        sample: h,
    }
}

/// What one version of the file is, for the preview.
#[derive(Clone, Copy)]
enum Side<'a> {
    /// The file didn't exist on this side.
    Absent,
    /// An image to decode, and its size from the header.
    Image(&'a [u8], (u32, u32)),
    /// An image bigger than `[preview] max_mb`.
    TooBig,
    /// Something else: `"PDF document"`.
    Other(&'static str),
}

fn side(b: &[u8], max_bytes: usize, svg: bool) -> Side<'_> {
    if b.is_empty() {
        return Side::Absent;
    }
    if svg {
        return match crate::preview::render::svg_size(b) {
            Some(_) if b.len() > max_bytes => Side::TooBig,
            Some(d) => Side::Image(b, d),
            None => Side::Other("text file"),
        };
    }
    let Some(f) = sniff(b) else {
        return Side::Other("binary file");
    };
    match f.dims {
        Some((w, h)) if w > 0 && h > 0 && DECODABLE.contains(&f.name) => {
            if b.len() > max_bytes {
                Side::TooBig
            } else {
                Side::Image(b, (w, h))
            }
        }
        _ => Side::Other(f.name),
    }
}

impl Side<'_> {
    fn dims(self) -> Option<(u32, u32)> {
        match self {
            Side::Image(_, d) => Some(d),
            _ => None,
        }
    }
}

/// A decoded image: one frame, or an animation's frames, each with the time
/// (ms from the start) it's shown until.
struct Decoded {
    frames: Vec<(TextureHandle, u64)>,
    /// How many pixels the frames hold, together.
    pixels: u64,
    /// Stopped at [`MAX_FRAMES`] or [`FRAME_PIXELS`].
    truncated: bool,
    /// An animation's first frame, shown while the rest decode.
    partial: bool,
}

impl Decoded {
    fn total_ms(&self) -> u64 {
        self.frames.last().map_or(0, |f| f.1)
    }

    fn animated(&self) -> bool {
        self.partial || self.frames.len() > 1
    }

    /// The frame shown at `t` ms, looping.
    fn frame_at(&self, t: u64) -> usize {
        let total = self.total_ms();
        if total == 0 {
            return 0;
        }
        let t = t % total;
        self.frames.partition_point(|f| f.1 <= t)
    }
}

/// A rectangle of an image: x, y, width, height.
type Bounds = (u32, u32, u32, u32);

/// Where the two versions of a still image differ.
struct Difference {
    tex: TextureHandle,
    changed: u64,
    total: u64,
    /// The smallest rectangle holding every change.
    bounds: Option<Bounds>,
}

enum Slot<T> {
    Pending,
    Ready(Arc<T>),
    Failed(String),
}

// Not derived: that would need `T: Clone`, and only the `Arc` is cloned.
impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        match self {
            Slot::Pending => Slot::Pending,
            Slot::Ready(t) => Slot::Ready(t.clone()),
            Slot::Failed(e) => Slot::Failed(e.clone()),
        }
    }
}

enum Job {
    Decode(Key, Arc<[u8]>),
    Diff((Key, Key), Arc<[u8]>, Arc<[u8]>),
    /// A video's frames, sampled over the longer of it and the other version.
    Frames(StripKey, Arc<[u8]>, Option<Arc<[u8]>>),
}

/// A video's bytes, and the other version's it's sampled alongside.
type StripKey = (Key, Option<Key>);

/// Frames from a video, at the same moments as the other version's, and what
/// ffprobe said about it. A moment past this version's end has no frame.
struct Strip {
    frames: Vec<(f64, Option<TextureHandle>)>,
    probe: video::Probe,
}

/// How many frames a video's strip shows.
const STRIP: usize = 5;
/// Videos whose frames are kept.
const KEEP_VIDEOS: usize = 6;

struct Cache {
    images: LruCache<Key, Slot<Decoded>>,
    /// The pixels of the decoded `images`.
    pixels: u64,
    diffs: LruCache<(Key, Key), Slot<Difference>>,
    videos: LruCache<StripKey, Slot<Strip>>,
    /// Work for the decoding threads. The newest goes first: it's what was just
    /// scrolled to.
    queue: Vec<Job>,
    workers: usize,
}

impl Cache {
    fn new() -> Self {
        Self {
            images: LruCache::new(NonZeroUsize::new(KEEP_IMAGES).unwrap()),
            diffs: LruCache::new(NonZeroUsize::new(KEEP_DIFFS).unwrap()),
            videos: LruCache::new(NonZeroUsize::new(KEEP_VIDEOS).unwrap()),
            pixels: 0,
            queue: Vec::new(),
            workers: 0,
        }
    }

    /// The newest job whose result is still wanted: one for an image the cache
    /// has dropped since it was asked for is skipped.
    fn next_job(&mut self) -> Option<Job> {
        while let Some(job) = self.queue.pop() {
            let wanted = match &job {
                Job::Decode(k, _) => self.images.contains(k),
                Job::Diff(k, ..) => self.diffs.contains(k),
                Job::Frames(k, ..) => self.videos.contains(k),
            };
            if wanted {
                return Some(job);
            }
        }
        None
    }
}

/// The cache, and what wakes the decoding threads.
struct Pool {
    cache: Mutex<Cache>,
    wake: Condvar,
}

type Shared = Arc<Pool>;

/// Threads that decode, so a big GIF doesn't hold up the image after it.
const WORKERS: usize = 2;

fn cache(ctx: &egui::Context) -> Shared {
    let id = egui::Id::unique("image_preview_cache");
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(id, || {
            Arc::new(Pool {
                cache: Mutex::new(Cache::new()),
                wake: Condvar::new(),
            })
        })
        .clone()
    })
}

/// Queue `job`, starting the decoding threads the first times.
fn send(ctx: &egui::Context, shared: &Shared, c: &mut Cache, job: Job) {
    c.queue.push(job);
    if c.workers < WORKERS {
        let (ctx, pool) = (ctx.clone(), shared.clone());
        let spawned = std::thread::Builder::new()
            .name("image-preview".into())
            .spawn(move || {
                loop {
                    let job = {
                        let mut c = lock(&pool);
                        loop {
                            if let Some(job) = c.next_job() {
                                break job;
                            }
                            c = pool.wake.wait(c).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    run(&ctx, &pool, job);
                    ctx.request_repaint();
                }
            });
        if spawned.is_ok() {
            c.workers += 1;
        }
    }
    shared.wake.notify_one();
}

/// Whether an image or a difference is still being worked out: the screenshot
/// mode waits for them.
pub(super) fn busy(ctx: &egui::Context) -> bool {
    let shared = cache(ctx);
    let c = lock(&shared);
    c.images
        .iter()
        .any(|(_, s)| matches!(s, Slot::Pending) || matches!(s, Slot::Ready(d) if d.partial))
        || c.diffs.iter().any(|(_, s)| matches!(s, Slot::Pending))
        || c.videos.iter().any(|(_, s)| matches!(s, Slot::Pending))
}

fn run(ctx: &egui::Context, shared: &Shared, job: Job) {
    match job {
        Job::Decode(k, bytes) => {
            let first = |d: Decoded| lock(shared).store(k, Slot::Ready(Arc::new(d)));
            let slot = match decode_with(ctx, &bytes, &first) {
                Ok(d) => Slot::Ready(Arc::new(d)),
                Err(e) => Slot::Failed(e),
            };
            lock(shared).store(k, slot);
        }
        Job::Diff(k, a, b) => {
            let slot = match difference(ctx, &a, &b) {
                Ok(d) => Slot::Ready(Arc::new(d)),
                Err(e) => Slot::Failed(e),
            };
            lock(shared).diffs.put(k, slot);
        }
        Job::Frames(k, bytes, other) => {
            let slot = match strip(ctx, &bytes, other.as_deref()) {
                Ok(s) => Slot::Ready(Arc::new(s)),
                Err(e) => Slot::Failed(e),
            };
            lock(shared).videos.put(k, slot);
        }
    }
}

/// A video's frames, taken with ffmpeg and uploaded. With the other version,
/// both are sampled at the same moments, spread over the longer one, so the
/// strips compare column by column.
fn strip(ctx: &egui::Context, bytes: &[u8], other: Option<&[u8]>) -> Result<Strip, String> {
    let t = match video::tools() {
        Some(Ok(t)) => t,
        _ => return Err("ffmpeg isn't available".into()),
    };
    let probe = video::probe(&t, bytes)?;
    let other_secs = other.and_then(|b| video::probe(&t, b).ok()?.secs);
    let span = match (probe.secs, other_secs) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let frames = video::frames(&t, bytes, &video::times(span, STRIP))?
        .into_iter()
        .map(|(at, png)| {
            let tex = match png {
                Some(png) => Some(upload(ctx, &shrink(still(&png)?, MAX_SIDE))),
                None => None,
            };
            Ok((at, tex))
        })
        .collect::<Result<_, String>>()?;
    Ok(Strip { frames, probe })
}

/// A video's strip, or a request to make it.
fn frames(ctx: &egui::Context, shared: &Shared, bytes: &[u8], other: &[u8]) -> Slot<Strip> {
    let other = (!other.is_empty()).then_some(other);
    let k = (key(bytes), other.map(key));
    let mut c = lock(shared);
    if let Some(s) = c.videos.get(&k) {
        return s.clone();
    }
    c.videos.put(k, Slot::Pending);
    let job = Job::Frames(k, Arc::from(bytes), other.map(Arc::from));
    send(ctx, shared, &mut c, job);
    Slot::Pending
}

/// A changed video's versions, one row of frames each, with what ffprobe says
/// about them. The rows' height comes from the width, so it doesn't change
/// when the frames arrive.
fn video_strips(ui: &mut egui::Ui, inp: Input, pal: &Palette, width: f32) -> bool {
    let ctx = ui.ctx().clone();
    let shared = cache(&ctx);
    let present: Vec<(&str, &[u8], &[u8])> = match (inp.old.is_empty(), inp.new.is_empty()) {
        (false, false) => vec![
            ("Original", inp.old, inp.new),
            ("Modified", inp.new, inp.old),
        ],
        (true, _) => vec![("Added", inp.new, &[])],
        (false, true) => vec![("Deleted", inp.old, &[])],
    };
    let slots: Vec<Slot<Strip>> = present
        .iter()
        .map(|&(_, b, other)| frames(&ctx, &shared, b, other))
        .collect();
    // What ffprobe said about each version, field by field, to mark what changed.
    let fields: Vec<Option<[Option<String>; 4]>> = slots
        .iter()
        .map(|s| match s {
            Slot::Ready(s) => Some(s.probe.fields()),
            _ => None,
        })
        .collect();
    let stage = Stage {
        old: Side::Absent,
        new: Side::Absent,
        dec: [None, None],
        t: 0,
        pal,
        zoom: None,
    };
    let mut clicked = false;
    let pad = 12.0;
    let inner = width - pad * 2.0;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(pad as i8, 8))
        .show(ui, |ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let gap = 8.0;
            let cell_w = (inner - gap * (STRIP as f32 - 1.0)) / STRIP as f32;
            let cell = vec2(cell_w, (cell_w * 9.0 / 16.0).min(160.0));
            for (n, (&(label, bytes, _), slot)) in present.iter().zip(&slots).enumerate() {
                let other = fields.get(1 - n.min(1)).filter(|_| fields.len() == 2);
                ui.label(about(
                    label,
                    bytes.len(),
                    fields[n].as_ref(),
                    other.and_then(|o| o.as_ref()),
                    slot,
                    pal,
                ));
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(inner, cell.y + 16.0), Sense::click());
                clicked |= resp.clicked();
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let p = ui.painter_at(rect.expand(1.0));
                match slot {
                    Slot::Ready(s) => {
                        for (i, (at, tex)) in s.frames.iter().enumerate() {
                            let box_ = Rect::from_min_size(
                                pos2(rect.left() + i as f32 * (cell_w + gap), rect.top()),
                                cell,
                            );
                            p.rect_filled(box_, 3.0, pal.canvas);
                            match tex {
                                Some(tex) => {
                                    let [w, h] = tex.size();
                                    let size = fit((w as u32, h as u32), box_.size());
                                    let at_rect = Rect::from_center_size(box_.center(), size);
                                    p.image(tex.id(), at_rect, unit(), Color32::WHITE);
                                }
                                None => {
                                    p.text(
                                        box_.center(),
                                        Align2::CENTER_CENTER,
                                        "ended",
                                        FontId::proportional(11.0),
                                        pal.faint,
                                    );
                                }
                            }
                            stage.caption(
                                &p,
                                pos2(box_.center().x, box_.bottom() + 2.0),
                                &video::duration(*at),
                            );
                        }
                    }
                    Slot::Pending => {
                        stage.empty(
                            &p,
                            Rect::from_min_size(rect.min, vec2(inner, cell.y)),
                            "Taking frames with ffmpeg…",
                        );
                    }
                    Slot::Failed(e) => {
                        stage.empty(&p, Rect::from_min_size(rect.min, vec2(inner, cell.y)), e);
                    }
                }
            }
        });
    clicked
}

/// A video strip's label: `Modified · 4.0 s, 1280x720, h264 30 fps, no audio ·
/// 1.6 MB`, each field that differs from the other version's in amber.
fn about(
    label: &str,
    len: usize,
    mine: Option<&[Option<String>; 4]>,
    other: Option<&[Option<String>; 4]>,
    slot: &Slot<Strip>,
    pal: &Palette,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font = FontId::proportional(11.5);
    let mut push = |t: &str, col: Color32| {
        job.append(t, 0.0, egui::TextFormat::simple(font.clone(), col));
    };
    push(&format!("{label} · "), pal.muted);
    match (mine, slot) {
        (Some(f), _) => {
            let mut first = true;
            for (i, v) in f.iter().enumerate() {
                let Some(v) = v else { continue };
                if !first {
                    push(", ", pal.muted);
                }
                first = false;
                let changed = other.is_some_and(|o| o[i].as_ref() != Some(v));
                push(v, if changed { pal.amber } else { pal.muted });
            }
        }
        (None, Slot::Failed(_)) => push("couldn't be read", pal.muted),
        (None, _) => push("reading…", pal.muted),
    }
    push(&format!(" · {}", summary::size(len)), pal.muted);
    job
}

impl Cache {
    /// Keep `slot` for `k`, dropping the least recently drawn images while there
    /// are too many, or they hold too many pixels.
    fn store(&mut self, k: Key, slot: Slot<Decoded>) {
        let px = |s: &Slot<Decoded>| match s {
            Slot::Ready(d) => d.pixels,
            _ => 0,
        };
        self.pixels += px(&slot);
        if let Some((_, gone)) = self.images.push(k, slot) {
            self.pixels -= px(&gone);
        }
        while self.pixels > KEEP_PIXELS && self.images.len() > 1 {
            let Some((_, gone)) = self.images.pop_lru() else {
                break;
            };
            self.pixels -= px(&gone);
        }
    }
}

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, Cache> {
    shared.cache.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The decoded `bytes`, or a request to decode them.
fn image(ctx: &egui::Context, shared: &Shared, bytes: &[u8]) -> Slot<Decoded> {
    let k = key(bytes);
    let mut c = lock(shared);
    if let Some(s) = c.images.get(&k) {
        return s.clone();
    }
    c.store(k, Slot::Pending);
    send(ctx, shared, &mut c, Job::Decode(k, Arc::from(bytes)));
    Slot::Pending
}

fn diff(ctx: &egui::Context, shared: &Shared, a: &[u8], b: &[u8]) -> Slot<Difference> {
    let k = (key(a), key(b));
    let mut c = lock(shared);
    if let Some(s) = c.diffs.get(&k) {
        return s.clone();
    }
    c.diffs.put(k, Slot::Pending);
    send(
        ctx,
        shared,
        &mut c,
        Job::Diff(k, Arc::from(a), Arc::from(b)),
    );
    Slot::Pending
}

fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_image_width = Some(16_384);
    l.max_image_height = Some(16_384);
    l.max_alloc = Some(512 * 1024 * 1024);
    l
}

/// Whether these bytes are an SVG rather than an image `image` decodes.
fn is_svg(bytes: &[u8]) -> bool {
    sniff(bytes).is_none() && crate::preview::render::svg_size(bytes).is_some()
}

/// An SVG drawn at least [`SVG_SIDE`] pixels on its longer side, so a small icon
/// stays sharp when the preview enlarges it, and at most [`MAX_SIDE`].
fn rasterise(bytes: &[u8]) -> Result<RgbaImage, String> {
    use resvg::{tiny_skia, usvg};
    // System fonts load the first time an SVG has text, on a decoding thread.
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            // Never read files the SVG points at: it's the agent's to write.
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &*FONTS,
    };
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers)
        .map_err(|e| e.to_string())?;
    let size = tree.size();
    let long = size.width().max(size.height());
    let s = long.clamp(SVG_SIDE as f32, MAX_SIDE as f32) / long;
    let px = |v: f32| ((v * s).round() as u32).clamp(1, MAX_SIDE);
    let (w, h) = (px(size.width()), px(size.height()));
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("the SVG has no area")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(s, s),
        &mut pm.as_mut(),
    );
    RgbaImage::from_raw(w, h, pm.take_demultiplied()).ok_or_else(|| "bad SVG raster".into())
}

fn still(bytes: &[u8]) -> Result<RgbaImage, String> {
    if is_svg(bytes) {
        return rasterise(bytes);
    }
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    let mut r = image::ImageReader::with_format(Cursor::new(bytes), format);
    r.limits(limits());
    Ok(r.decode().map_err(|e| e.to_string())?.into_rgba8())
}

#[cfg(test)]
fn decode(ctx: &egui::Context, bytes: &[u8]) -> Result<Decoded, String> {
    decode_with(ctx, bytes, &|_| {})
}

/// [`decode`], handing an animation's first frame to `first` as soon as it's
/// ready: a long GIF takes a second or more to decode in full.
fn decode_with(
    ctx: &egui::Context,
    bytes: &[u8],
    first: &dyn Fn(Decoded),
) -> Result<Decoded, String> {
    let e = |e: image::ImageError| e.to_string();
    let format = if is_svg(bytes) {
        None
    } else {
        Some(image::guess_format(bytes).map_err(e)?)
    };
    let frames = match format {
        None => None,
        Some(format) => match format {
            ImageFormat::Gif => {
                let mut d = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(e)?;
                d.set_limits(limits()).map_err(e)?;
                Some(d.into_frames())
            }
            ImageFormat::WebP => {
                let mut d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(e)?;
                if d.has_animation() {
                    d.set_limits(limits()).map_err(e)?;
                    Some(d.into_frames())
                } else {
                    None
                }
            }
            _ => None,
        },
    };
    let Some(frames) = frames else {
        let img = shrink(still(bytes)?, MAX_SIDE);
        return Ok(Decoded {
            frames: vec![(upload(ctx, &img), 0)],
            pixels: u64::from(img.width()) * u64::from(img.height()),
            truncated: false,
            partial: false,
        });
    };
    let (mut out, mut t, mut pixels, mut truncated) = (Vec::new(), 0, 0, false);
    for f in frames {
        if out.len() >= MAX_FRAMES || pixels >= FRAME_PIXELS {
            truncated = true;
            break;
        }
        let f = f.map_err(e)?;
        let (n, d) = f.delay().numer_denom_ms();
        // Browsers play delays this short at 10 frames a second, as GIFs expect.
        let ms = u64::from(n.checked_div(d).unwrap_or(0));
        t += if ms < 20 { 100 } else { ms };
        let img = shrink(f.into_buffer(), ANIM_SIDE);
        pixels += u64::from(img.width()) * u64::from(img.height());
        out.push((upload(ctx, &img), t));
        if out.len() == 1 {
            first(Decoded {
                frames: out.clone(),
                pixels,
                truncated: false,
                partial: true,
            });
            ctx.request_repaint();
        }
    }
    if out.is_empty() {
        return Err("the image has no frames".into());
    }
    Ok(Decoded {
        frames: out,
        pixels,
        truncated,
        partial: false,
    })
}

/// `img` no bigger than `max` on its longer side.
fn shrink(img: RgbaImage, max: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= max {
        return img;
    }
    let s = f64::from(max) / f64::from(w.max(h));
    let size = |v: u32| ((f64::from(v) * s).round() as u32).max(1);
    // Averaging each output pixel's area: as smooth as a triangle filter when
    // shrinking, and about four times faster on a 12 MP photo, which is most of
    // the wait before a big image shows.
    image::imageops::thumbnail(&img, size(w), size(h))
}

fn upload(ctx: &egui::Context, img: &RgbaImage) -> TextureHandle {
    let size = [img.width() as usize, img.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    ctx.load_texture(
        "image-preview",
        color,
        TextureOptions {
            // Pixels stay sharp when a small image is drawn bigger.
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Linear,
            wrap_mode: egui::TextureWrapMode::ClampToEdge,
            mipmap_mode: Some(egui::TextureFilter::Linear),
        },
    )
}

/// Compare two images of the same size pixel by pixel, at full size. The picture
/// is the new version dimmed to grey, with every block holding a changed pixel
/// in red, so even a single changed pixel shows once shrunk.
fn difference(ctx: &egui::Context, a: &[u8], b: &[u8]) -> Result<Difference, String> {
    let (a, b) = (still(a)?, still(b)?);
    if a.dimensions() != b.dimensions() {
        return Err("the two versions are different sizes".into());
    }
    let (w, h) = a.dimensions();
    let k = w.max(h).div_ceil(MAX_SIDE).max(1);
    let (dw, dh) = (w.div_ceil(k), h.div_ceil(k));
    let mut hit = vec![false; (dw * dh) as usize];
    let (mut changed, mut x0, mut y0, mut x1, mut y1) = (0u64, u32::MAX, u32::MAX, 0, 0);
    for (x, y, pa) in a.enumerate_pixels() {
        if pa != b.get_pixel(x, y) {
            changed += 1;
            hit[((y / k) * dw + x / k) as usize] = true;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    let out = RgbaImage::from_fn(dw, dh, |x, y| {
        if hit[(y * dw + x) as usize] {
            return image::Rgba([240, 60, 80, 255]);
        }
        let p = b.get_pixel((x * k).min(w - 1), (y * k).min(h - 1)).0;
        let luma = (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10;
        // Transparent pixels dim toward black like the rest.
        let v = (luma * u32::from(p[3]) / 255 / 3 + 24) as u8;
        image::Rgba([v, v, v, 255])
    });
    Ok(Difference {
        tex: upload(ctx, &out),
        changed,
        total: u64::from(w) * u64::from(h),
        bounds: (changed > 0).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1)),
    })
}

/// How the two versions are shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Mode {
    #[default]
    SideBySide,
    Swipe,
    Onion,
    Difference,
}

/// How a file's preview is set up, kept between frames.
#[derive(Clone, Copy, Debug)]
struct View {
    mode: Mode,
    /// Where the swipe divider is, and how opaque the new version is in the
    /// onion skin: 0 to 1.
    swipe: f32,
    onion: f32,
    playing: bool,
    /// While playing: the time (s) the animation started. Paused: its position (ms).
    origin: f64,
    paused_at: u64,
    /// Drawn at actual size rather than fitted, centered on `center`: the spot of
    /// the images (0 to 1 across and down) in the middle of the view.
    zoom: bool,
    center: Vec2,
    /// A drag in the swipe view that started on the divider moves it; any other
    /// drag of a zoomed view pans.
    swipe_grab: bool,
}

impl View {
    fn new(now: f64) -> Self {
        Self {
            mode: Mode::default(),
            swipe: 0.5,
            onion: 0.5,
            playing: true,
            origin: now,
            paused_at: 0,
            zoom: false,
            center: vec2(0.5, 0.5),
            swipe_grab: false,
        }
    }

    fn time(&self, now: f64) -> u64 {
        if self.playing {
            ((now - self.origin).max(0.0) * 1000.0) as u64
        } else {
            self.paused_at
        }
    }

    /// Stop the animation at `t` ms.
    fn pause_at(&mut self, t: u64) {
        self.paused_at = t;
        self.playing = false;
    }
}

/// The size `dims` is drawn at to fit `room`: never bigger than the image itself,
/// except that tiny images grow to [`MIN_SIDE`].
fn fit(dims: (u32, u32), room: Vec2) -> Vec2 {
    let (w, h) = (dims.0 as f32, dims.1 as f32);
    let up = (MIN_SIDE / w.max(h)).max(1.0);
    let s = (room.x / w).min(room.y / h).min(up);
    vec2(w * s, h * s)
}

/// The size a picture `dims` big is drawn at in the actual-size view, next to
/// the other version `other`: the bigger of the two pixel for pixel, and the
/// smaller scaled up into the same box, so both show the same spot at the same
/// scale, as they do fitted.
fn actual(dims: (u32, u32), other: Option<(u32, u32)>) -> Vec2 {
    let (w, h) = (dims.0 as f32, dims.1 as f32);
    match other {
        Some((ow, oh)) if u64::from(ow) * u64::from(oh) > u64::from(dims.0) * u64::from(dims.1) => {
            let s = (ow as f32 / w).min(oh as f32 / h);
            vec2(w * s, h * s)
        }
        _ => vec2(w, h),
    }
}

/// The zoom's spot `c` moved as little as it takes for a picture drawn `size`
/// big to fill `room`, or centered along a side it doesn't fill, so panning
/// never shows past its edge.
fn keep_filled(c: Vec2, size: Vec2, room: Vec2) -> Vec2 {
    let axis = |c: f32, len: f32, room: f32| {
        let half = room / 2.0 / len;
        if half >= 0.5 {
            0.5
        } else {
            c.clamp(half, 1.0 - half)
        }
    };
    vec2(axis(c.x, size.x, room.x), axis(c.y, size.y, room.y))
}

/// How big a picture drawn `drawn` wide is next to its `width` pixels: `"34%"`,
/// `"6x"`, or `"actual size"`.
fn scale_label(drawn: f32, width: u32) -> String {
    let s = drawn / width as f32;
    if (s - 1.0).abs() < 0.005 {
        "actual size".into()
    } else if s > 1.0 {
        let r = (s * 10.0).round() / 10.0;
        if (r - r.round()).abs() < 0.05 {
            format!("{}x", r.round() as u32)
        } else {
            format!("{r:.1}x")
        }
    } else {
        format!("{}%", ((s * 100.0).round() as u32).max(1))
    }
}

/// Draw the preview of a binary file's versions, `width` wide. Returns whether it
/// was clicked, which selects the hunk.
pub(super) fn show(ui: &mut egui::Ui, inp: Input, pal: &Palette, width: f32) -> bool {
    let cfg = settings();
    if !inp.svg && (video::is_video(inp.old) || video::is_video(inp.new)) {
        // Frames only when the reviewer turned video previews on and ffmpeg is
        // there; otherwise the summary line says what it can.
        return matches!(video::tools(), Some(Ok(_))) && video_strips(ui, inp, pal, width);
    }
    if !cfg.images && !inp.svg {
        return false;
    }
    let (old, new) = (
        side(inp.old, cfg.max_bytes(), inp.svg),
        side(inp.new, cfg.max_bytes(), inp.svg),
    );
    let is_image = |s: Side| matches!(s, Side::Image(..) | Side::TooBig);
    if !is_image(old) && !is_image(new) {
        return false;
    }
    let ctx = ui.ctx().clone();
    let shared = cache(&ctx);
    let now = ctx.input(|i| i.time);
    let view_id = egui::Id::unique(("image_preview_view", inp.fi, inp.svg));
    let mut view = ctx
        .data(|d| d.get_temp::<View>(view_id))
        .unwrap_or_else(|| View::new(now));

    let both = matches!((old, new), (Side::Image(..), Side::Image(..)));
    let decoded = |s: Side| match s {
        Side::Image(b, _) => Some(image(&ctx, &shared, b)),
        _ => None,
    };
    let (dec_old, dec_new) = (decoded(old), decoded(new));
    let ready = |s: &Option<Slot<Decoded>>| match s {
        Some(Slot::Ready(d)) => Some(d.clone()),
        _ => None,
    };
    let (ready_old, ready_new) = (ready(&dec_old), ready(&dec_new));
    let animated = [&ready_old, &ready_new]
        .iter()
        .any(|d| d.as_ref().is_some_and(|d| d.animated()));
    let can_diff = both && old.dims() == new.dims() && !animated;
    if !both || (view.mode == Mode::Difference && !can_diff) {
        view.mode = Mode::SideBySide;
    }

    let pad = 12.0;
    let inner_w = width - pad * 2.0;
    // Whether fitting shrinks either version, so actual size shows more.
    let shrunk = [old, new].iter().any(|s| {
        s.dims()
            .is_some_and(|d| fit(d, vec2(inner_w, MAX_H)).x < d.0 as f32 - 0.5)
    });
    if !shrunk {
        view.zoom = false;
    }
    let diff_slot = (view.mode == Mode::Difference).then(|| diff(&ctx, &shared, inp.old, inp.new));
    let change = match &diff_slot {
        Some(Slot::Ready(d)) => d.bounds,
        _ => None,
    };

    let mut clicked = false;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(pad as i8, 8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
            let may_move = [inp.old, inp.new]
                .iter()
                .any(|b| sniff(b).is_some_and(|f| matches!(f.name, "GIF image" | "WebP image")));
            let tools = Tools {
                both,
                can_diff,
                may_move,
                shrunk,
                change: change.zip(new.dims()),
            };
            toolbar(ui, &mut view, &tools, [&ready_old, &ready_new], now, pal);
            let stage = Stage {
                old,
                new,
                dec: [dec_old.as_ref(), dec_new.as_ref()],
                t: view.time(now),
                pal,
                zoom: view.zoom.then_some(view.center),
            };
            let (hit, pan) = match view.mode {
                Mode::SideBySide => stage.side_by_side(ui, inner_w),
                Mode::Swipe => stage.swipe(ui, inner_w, &mut view.swipe, &mut view.swipe_grab),
                Mode::Onion => stage.onion(ui, inner_w, view.onion),
                Mode::Difference => {
                    let slot = diff_slot.clone().unwrap_or(Slot::Pending);
                    stage.difference(ui, inner_w, slot)
                }
            };
            clicked = hit;
            if let Some(d) = new.dims().or(old.dims()) {
                let room = if view.mode == Mode::SideBySide && both {
                    vec2((inner_w - 16.0) / 2.0, MAX_H)
                } else {
                    vec2(inner_w, MAX_H)
                };
                let size = actual(d, old.dims());
                let c = view.center - pan / size;
                view.center = keep_filled(c, size, room);
            }
        });

    // Keep an animation moving, but only while it's on screen.
    if animated && view.playing && ui.is_rect_visible(ui.min_rect()) {
        let t = view.time(now);
        let next = [&ready_old, &ready_new]
            .iter()
            .filter_map(|d| d.as_ref().filter(|d| d.animated()))
            .map(|d| {
                let total = d.total_ms().max(1);
                let i = d.frame_at(t);
                d.frames[i].1.saturating_sub(t % total).max(1)
            })
            .min()
            .unwrap_or(100);
        ctx.request_repaint_after(std::time::Duration::from_millis(next));
    }
    ctx.data_mut(|d| d.insert_temp(view_id, view));
    clicked
}

/// One image on its own, as wide as `width` allows: a notebook cell's output.
/// The bytes must stay where they are between frames (they key the cache).
pub(super) fn picture(ui: &mut egui::Ui, bytes: &[u8], width: f32, pal: &Palette) {
    let s = side(bytes, settings().max_bytes(), false);
    let Some(dims) = s.dims() else {
        let what = match s {
            Side::TooBig => "image too big to preview",
            Side::Other(name) => name,
            _ => "image",
        };
        ui.label(
            egui::RichText::new(format!("[{what}]"))
                .size(12.0)
                .color(pal.faint),
        );
        return;
    };
    let (rect, _) = ui.allocate_exact_size(fit(dims, vec2(width, MAX_H)), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let ctx = ui.ctx().clone();
    let slot = image(&ctx, &cache(&ctx), bytes);
    let stage = Stage {
        old: Side::Absent,
        new: s,
        dec: [None, None],
        t: 0,
        pal,
        zoom: None,
    };
    stage.paint(ui, ui.painter(), rect, &slot, Color32::WHITE);
}

/// What the toolbar offers.
struct Tools {
    /// Both versions are images: the four modes.
    both: bool,
    /// Same size and still: the difference view.
    can_diff: bool,
    /// A GIF or WebP, which may move: the row for its controls, even before it's
    /// decoded, so the hunk doesn't grow when the frames arrive.
    may_move: bool,
    /// Fitting shrinks a version: actual size.
    shrunk: bool,
    /// Where the pixels changed, and the image's size: zoom to it.
    change: Option<(Bounds, (u32, u32))>,
}

/// The mode buttons and zoom on one row; an animation's controls on the next.
fn toolbar(
    ui: &mut egui::Ui,
    view: &mut View,
    tools: &Tools,
    dec: [&Option<Arc<Decoded>>; 2],
    now: f64,
    pal: &Palette,
) {
    let anim = dec
        .iter()
        .rev()
        .find_map(|d| d.as_ref().filter(|d| d.animated()).cloned());
    if tools.both || tools.shrunk {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 28.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                if tools.both {
                    mode_buttons(ui, view, tools.can_diff, pal);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tools.shrunk {
                        let r = toggle_button(ui, "Actual size", None, view.zoom, true, pal)
                            .on_hover_text(
                                "Draw the pictures pixel for pixel, both moved together: drag to pan. A smaller version is scaled up to match the bigger one.",
                            );
                        if r.clicked() {
                            view.zoom = !view.zoom;
                            if !view.zoom {
                                view.center = vec2(0.5, 0.5);
                            }
                        }
                    }
                    if view.mode == Mode::Difference
                        && let Some(((x, y, w, h), (iw, ih))) = tools.change
                        && tools.shrunk
                    {
                        let r = toggle_button(ui, "Zoom to change", None, false, true, pal)
                            .on_hover_text("Actual size, centered on the pixels that changed");
                        if r.clicked() {
                            view.zoom = true;
                            view.center = vec2(
                                (x as f32 + w as f32 / 2.0) / iw as f32,
                                (y as f32 + h as f32 / 2.0) / ih as f32,
                            );
                        }
                    }
                });
            },
        );
    }
    if let Some(a) = anim {
        anim_controls(ui, view, &a, now, pal);
    } else if tools.may_move {
        // Room for the controls until the frames arrive.
        ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    }
}

fn mode_buttons(ui: &mut egui::Ui, view: &mut View, can_diff: bool, pal: &Palette) {
    let modes = [
        (Mode::SideBySide, "Side by side"),
        (Mode::Swipe, "Swipe"),
        (Mode::Onion, "Onion skin"),
        (Mode::Difference, "Difference"),
    ];
    for (m, label) in modes {
        let enabled = m != Mode::Difference || can_diff;
        let r = toggle_button(ui, label, None, view.mode == m, enabled, pal);
        let r = if enabled {
            r
        } else {
            r.on_hover_text(
                "Only for still images of the same size: the pixels are compared one by one.",
            )
        };
        if enabled && r.clicked() {
            view.mode = m;
        }
    }
    if view.mode == Mode::Onion {
        ui.add_space(6.0);
        ui.add(egui::Slider::new(&mut view.onion, 0.0..=1.0).show_value(false))
            .on_hover_text("How much of the new version shows over the original");
    }
}

/// Play or pause, step a frame either way, and scrub: the newer version's frames,
/// with the older one on the same clock.
fn anim_controls(ui: &mut egui::Ui, view: &mut View, a: &Decoded, now: f64, pal: &Palette) {
    let n = a.frames.len();
    let total = a.total_ms().max(1);
    // Frame `i` shows from the end of the one before it.
    let start = |i: usize| if i == 0 { 0 } else { a.frames[i - 1].1 };
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 28.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let t = view.time(now);
            let i = a.frame_at(t);
            let label = if view.playing { "Pause" } else { "Play" };
            if toggle_button(ui, label, None, false, true, pal).clicked() {
                if view.playing {
                    view.pause_at(t % total);
                } else {
                    view.origin = now - view.paused_at as f64 / 1000.0;
                    view.playing = true;
                }
            }
            if toggle_button(ui, "◀ Frame", None, false, true, pal)
                .on_hover_text("Pause on the frame before")
                .clicked()
            {
                view.pause_at(start((i + n - 1) % n));
            }
            if toggle_button(ui, "Frame ▶", None, false, true, pal)
                .on_hover_text("Pause on the next frame")
                .clicked()
            {
                view.pause_at(start((i + 1) % n));
            }
            let more = if a.truncated { "+" } else { "" };
            let count = format!("{}/{n}{more}", i + 1);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(count)
                        .font(FontId::monospace(11.0))
                        .color(pal.faint),
                );
                let mut at = i;
                ui.spacing_mut().slider_width = (ui.available_width() - 12.0).max(60.0);
                let r = ui
                    .add(egui::Slider::new(&mut at, 0..=n - 1).show_value(false))
                    .on_hover_text("Drag to scrub through the frames");
                if r.changed() {
                    view.pause_at(start(at));
                }
            });
        },
    );
}

/// What the views draw from.
struct Stage<'a> {
    old: Side<'a>,
    new: Side<'a>,
    dec: [Option<&'a Slot<Decoded>>; 2],
    t: u64,
    pal: &'a Palette,
    /// Actual size, centered on this spot of the images (0 to 1).
    zoom: Option<Vec2>,
}

impl Stage<'_> {
    fn sides(&self) -> [(Side<'_>, Option<&Slot<Decoded>>); 2] {
        [(self.old, self.dec[0]), (self.new, self.dec[1])]
    }

    /// Where an image `dims` big goes in `room`: fitted and centered, or at actual
    /// size (see [`actual`]) with the zoom's spot in the middle.
    fn place(&self, dims: (u32, u32), room: Rect) -> Rect {
        match self.zoom {
            Some(c) => {
                let other = [self.old.dims(), self.new.dims()]
                    .into_iter()
                    .flatten()
                    .find(|&d| d != dims);
                let size = actual(dims, other);
                let c = keep_filled(c, size, room.size());
                Rect::from_min_size(room.center() - c * size, size)
            }
            None => Rect::from_center_size(room.center(), fit(dims, room.size())),
        }
    }

    /// How far a zoomed view was dragged this frame.
    fn pan(&self, resp: &egui::Response) -> Vec2 {
        if self.zoom.is_some() && resp.dragged() {
            resp.drag_delta()
        } else {
            Vec2::ZERO
        }
    }

    /// The caption under a picture: what it is, and how big it's drawn.
    fn label(&self, what: &str, dims: (u32, u32), drawn: Rect) -> String {
        format!("{what} · {}", scale_label(drawn.width(), dims.0))
    }

    /// Each version in its own column, or one column when the file was added or
    /// deleted. Returns whether it was clicked, and how far it was panned.
    fn side_by_side(&self, ui: &mut egui::Ui, w: f32) -> (bool, Vec2) {
        let present: Vec<usize> = (0..2)
            .filter(|&i| !matches!(self.sides()[i].0, Side::Absent))
            .collect();
        let gap = 16.0;
        let col_w = (w - gap * (present.len() as f32 - 1.0)) / present.len() as f32;
        let room = vec2(col_w, MAX_H);
        let box_h = if self.zoom.is_some() {
            MAX_H
        } else {
            present
                .iter()
                .map(|&i| self.sides()[i].0.dims().map_or(120.0, |d| fit(d, room).y))
                .fold(0.0, f32::max)
        };
        let sense = if self.zoom.is_some() {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, box_h + 22.0), sense);
        let resp = self.grab_cursor(resp);
        let pan = self.pan(&resp);
        if !ui.is_rect_visible(rect) {
            return (resp.clicked(), pan);
        }
        let p = ui.painter_at(rect.expand(1.0));
        for (n, &i) in present.iter().enumerate() {
            let (s, dec) = self.sides()[i];
            let col = Rect::from_min_size(
                pos2(rect.left() + n as f32 * (col_w + gap), rect.top()),
                vec2(col_w, box_h),
            );
            let label = match (present.len(), i) {
                (1, 0) => "Deleted",
                (1, _) => "Added",
                (_, 0) => "Original",
                _ => "Modified",
            };
            let under = pos2(col.center().x, col.bottom() + 6.0);
            match (s, dec) {
                (Side::Image(_, d), Some(slot)) => {
                    let at = self.place(d, col);
                    let clip = p.with_clip_rect(col.intersect(p.clip_rect()));
                    self.paint(ui, &clip, at, slot, Color32::WHITE);
                    if self.zoom.is_some() {
                        p.rect_stroke(
                            col,
                            0.0,
                            Stroke::new(1.0, self.pal.border_soft),
                            egui::StrokeKind::Outside,
                        );
                    }
                    self.caption(&p, under, &self.label(label, d, at));
                }
                (Side::TooBig, _) => {
                    let note = "Too big to preview: see [preview] max_mb";
                    self.empty(&p, col, note);
                    self.caption(&p, under, label);
                }
                (Side::Other(name), _) => {
                    self.empty(&p, col, &format!("{name}: no preview"));
                    self.caption(&p, under, label);
                }
                _ => {}
            }
        }
        (resp.clicked(), pan)
    }

    fn grab_cursor(&self, resp: egui::Response) -> egui::Response {
        if self.zoom.is_none() {
            resp
        } else if resp.dragged() {
            resp.on_hover_cursor(egui::CursorIcon::Grabbing)
        } else {
            resp.on_hover_cursor(egui::CursorIcon::Grab)
        }
    }

    /// One version over the other, the original showing left of a divider you
    /// drag. Zoomed, a drag that doesn't start on the divider pans.
    fn swipe(&self, ui: &mut egui::Ui, w: f32, at: &mut f32, grab: &mut bool) -> (bool, Vec2) {
        let (rect, resp, boxes) = self.overlay_stage(ui, w);
        let x = rect.left() + rect.width() * *at;
        if resp.drag_started() {
            *grab = self.zoom.is_none()
                || resp
                    .interact_pointer_pos()
                    .is_some_and(|p| (p.x - x).abs() < 14.0);
        }
        let moving = (resp.dragged() && *grab) || resp.clicked() && self.zoom.is_none();
        if let Some(pos) = resp.interact_pointer_pos()
            && moving
        {
            *at = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        }
        let pan = if *grab { Vec2::ZERO } else { self.pan(&resp) };
        let near = resp.hover_pos().is_some_and(|p| (p.x - x).abs() < 14.0);
        let resp = if self.zoom.is_none() || near || (resp.dragged() && *grab) {
            resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        } else {
            self.grab_cursor(resp)
        };
        if !ui.is_rect_visible(rect) {
            return (resp.clicked(), pan);
        }
        let x = rect.left() + rect.width() * *at;
        let stage = rect.with_max_y(rect.bottom() - 22.0);
        let p = ui.painter_at(stage.expand(1.0));
        if let Some(slot) = self.dec[1] {
            self.paint(ui, &p, boxes[1], slot, Color32::WHITE);
        }
        if let Some(slot) = self.dec[0] {
            let left = p.with_clip_rect(stage.with_max_x(x).intersect(p.clip_rect()));
            // The original covers the new version left of the divider, checks and all.
            self.paint(ui, &left, boxes[0], slot, Color32::WHITE);
        }
        p.line_segment(
            [pos2(x, stage.top()), pos2(x, stage.bottom())],
            Stroke::new(2.0, self.pal.text),
        );
        p.circle(
            pos2(x, stage.center().y),
            7.0,
            self.pal.surface,
            Stroke::new(2.0, self.pal.text),
        );
        let p = ui.painter_at(rect.expand(1.0));
        let y = rect.bottom() - 16.0;
        self.caption_at(&p, pos2(rect.left(), y), Align2::LEFT_TOP, "◀ Original");
        if let Some(d) = self.new.dims() {
            let s = scale_label(boxes[1].width(), d.0);
            self.caption(&p, pos2(rect.center().x, y), &s);
        }
        self.caption_at(&p, pos2(rect.right(), y), Align2::RIGHT_TOP, "Modified ▶");
        (resp.clicked(), pan)
    }

    /// The new version over the original, as see-through as the slider says.
    fn onion(&self, ui: &mut egui::Ui, w: f32, opacity: f32) -> (bool, Vec2) {
        let (rect, resp, boxes) = self.overlay_stage(ui, w);
        let resp = self.grab_cursor(resp);
        let pan = self.pan(&resp);
        if !ui.is_rect_visible(rect) {
            return (resp.clicked(), pan);
        }
        let stage = rect.with_max_y(rect.bottom() - 22.0);
        let p = ui.painter_at(stage.expand(1.0));
        if let Some(slot) = self.dec[0] {
            self.paint(ui, &p, boxes[0], slot, Color32::WHITE);
        }
        if let Some(Slot::Ready(d)) = self.dec[1] {
            let tex = &d.frames[d.frame_at(self.t)].0;
            let a = (opacity * 255.0).round() as u8;
            p.image(tex.id(), boxes[1], unit(), Color32::from_white_alpha(a));
        }
        let pct = (opacity * 100.0).round();
        let mut caption = format!("Modified at {pct}% over the original");
        if let Some(d) = self.new.dims() {
            caption = format!("{caption} · {}", scale_label(boxes[1].width(), d.0));
        }
        let p = ui.painter_at(rect.expand(1.0));
        self.caption(&p, pos2(rect.center().x, rect.bottom() - 16.0), &caption);
        (resp.clicked(), pan)
    }

    fn difference(&self, ui: &mut egui::Ui, w: f32, slot: Slot<Difference>) -> (bool, Vec2) {
        let (rect, resp, boxes) = self.overlay_stage(ui, w);
        let resp = self.grab_cursor(resp);
        let pan = self.pan(&resp);
        if !ui.is_rect_visible(rect) {
            return (resp.clicked(), pan);
        }
        let stage = rect.with_max_y(rect.bottom() - 22.0);
        let p = ui.painter_at(stage.expand(1.0));
        let caption = match &slot {
            Slot::Pending => {
                self.empty(&p, boxes[1].intersect(stage), "Comparing…");
                String::new()
            }
            Slot::Failed(e) => {
                self.empty(
                    &p,
                    boxes[1].intersect(stage),
                    &format!("Couldn't compare: {e}"),
                );
                String::new()
            }
            Slot::Ready(d) => {
                p.image(d.tex.id(), boxes[1], unit(), Color32::WHITE);
                match (d.bounds, self.new.dims()) {
                    (Some((x, y, bw, bh)), Some((iw, ih))) => {
                        // A box around everything that changed, so a few pixels
                        // in a big picture can be found.
                        let (sx, sy) =
                            (boxes[1].width() / iw as f32, boxes[1].height() / ih as f32);
                        let r = Rect::from_min_size(
                            boxes[1].min + vec2(x as f32 * sx, y as f32 * sy),
                            vec2(bw as f32 * sx, bh as f32 * sy),
                        )
                        .expand(3.0);
                        p.rect_stroke(
                            r,
                            2.0,
                            Stroke::new(1.5, self.pal.amber),
                            egui::StrokeKind::Outside,
                        );
                        let pct = d.changed as f64 * 100.0 / d.total as f64;
                        let pct = if pct < 0.1 {
                            "<0.1".to_owned()
                        } else {
                            format!("{pct:.1}")
                        };
                        let px = if d.changed == 1 { "pixel" } else { "pixels" };
                        format!(
                            "{} {px} differ ({pct}%), within {bw}x{bh} at {x},{y} · {}",
                            d.changed,
                            scale_label(boxes[1].width(), iw)
                        )
                    }
                    _ => "No pixel differs: the same picture, stored differently".into(),
                }
            }
        };
        let p = ui.painter_at(rect.expand(1.0));
        self.caption(&p, pos2(rect.center().x, rect.bottom() - 16.0), &caption);
        (resp.clicked(), pan)
    }

    /// The space for one picture of both versions, and where each is drawn in it,
    /// centered and fitted the same way, or at actual size around the zoom's spot.
    fn overlay_stage(&self, ui: &mut egui::Ui, w: f32) -> (Rect, egui::Response, [Rect; 2]) {
        let room = vec2(w, MAX_H);
        let h = if self.zoom.is_some() {
            MAX_H
        } else {
            [self.old, self.new]
                .iter()
                .filter_map(|s| s.dims().map(|d| fit(d, room).y))
                .fold(0.0, f32::max)
        };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h + 22.0), Sense::click_and_drag());
        let stage = rect.with_max_y(rect.bottom() - 22.0);
        let boxes = [self.old, self.new].map(|s| match s.dims() {
            Some(d) => self.place(d, stage),
            None => Rect::from_center_size(stage.center(), Vec2::ZERO),
        });
        (rect, resp, boxes)
    }

    /// The image in `slot` at `at`, over a checkerboard that shows transparency,
    /// or what's keeping it.
    fn paint(
        &self,
        ui: &egui::Ui,
        p: &egui::Painter,
        at: Rect,
        slot: &Slot<Decoded>,
        tint: Color32,
    ) {
        match slot {
            Slot::Pending => self.empty(p, at.intersect(p.clip_rect()), "Decoding…"),
            Slot::Failed(e) => {
                self.empty(
                    p,
                    at.intersect(p.clip_rect()),
                    &format!("Couldn't decode: {e}"),
                );
            }
            Slot::Ready(d) => {
                let checks = checkerboard(ui.ctx(), self.pal);
                let uv =
                    Rect::from_min_max(Pos2::ZERO, pos2(at.width() / 16.0, at.height() / 16.0));
                p.image(checks.id(), at, uv, tint);
                let tex = &d.frames[d.frame_at(self.t)].0;
                p.image(tex.id(), at, unit(), tint);
                p.rect_stroke(
                    at,
                    0.0,
                    Stroke::new(1.0, self.pal.border_soft),
                    egui::StrokeKind::Outside,
                );
            }
        }
    }

    fn empty(&self, p: &egui::Painter, at: Rect, text: &str) {
        let at = if at.width() < 1.0 || at.height() < 1.0 {
            Rect::from_center_size(at.center(), vec2(240.0, 120.0))
        } else {
            at
        };
        p.rect_filled(at, 4.0, self.pal.subtle);
        p.text(
            at.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(12.0),
            self.pal.faint,
        );
    }

    fn caption(&self, p: &egui::Painter, top: Pos2, text: &str) {
        self.caption_at(p, top, Align2::CENTER_TOP, text);
    }

    fn caption_at(&self, p: &egui::Painter, at: Pos2, align: Align2, text: &str) {
        p.text(at, align, text, FontId::proportional(11.0), self.pal.muted);
    }
}

fn unit() -> Rect {
    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))
}

/// A two-by-two checkerboard in the palette's quiet colors, repeated by the
/// texture coordinates: one square per 8 points.
fn checkerboard(ctx: &egui::Context, pal: &Palette) -> TextureHandle {
    let (a, b) = (pal.surface, pal.subtle);
    let id = egui::Id::unique(("image_preview_checks", a, b));
    if let Some(t) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return t;
    }
    let img = ColorImage::new([2, 2], vec![a, b, b, a]);
    let t = ctx.load_texture(
        "image-preview-checks",
        img,
        TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Nearest,
            wrap_mode: egui::TextureWrapMode::Repeat,
            mipmap_mode: None,
        },
    );
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_fn(w, h, |x, y| image::Rgba(f(x, y)));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn sides_are_images_only_when_decodable_and_small_enough() {
        let p = png(4, 2, |_, _| [0, 0, 0, 255]);
        assert!(matches!(side(&p, 1_000_000, false), Side::Image(_, (4, 2))));
        assert!(matches!(side(&p, 10, false), Side::TooBig));
        assert!(matches!(side(b"", 10, false), Side::Absent));
        assert!(matches!(
            side(b"%PDF-1.7", 100, false),
            Side::Other("PDF document")
        ));
        assert!(matches!(
            side(b"\0\x01\x02", 100, false),
            Side::Other("binary file")
        ));
    }

    #[test]
    fn svgs_are_images_only_in_their_rendered_view() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"/>"#;
        assert!(matches!(side(svg, 1000, true), Side::Image(_, (24, 12))));
        assert!(matches!(side(svg, 10, true), Side::TooBig));
        assert!(matches!(side(svg, 1000, false), Side::Other("binary file")));
        assert!(matches!(
            side(b"# notes", 1000, true),
            Side::Other("text file")
        ));
    }

    #[test]
    fn svgs_rasterise_sharp_and_ignore_files_they_point_at() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12">
            <rect width="12" height="12" fill="#ff0000"/>
            <image href="/etc/hostname" width="24" height="12"/>
        </svg>"##;
        let img = still(svg).unwrap();
        // Drawn at 1024 px wide, keeping the shape: red on the left, clear on the right.
        assert_eq!(img.dimensions(), (1024, 512));
        assert_eq!(img.get_pixel(100, 100).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(900, 100).0[3], 0);
        let ctx = egui::Context::default();
        assert_eq!(decode(&ctx, svg).unwrap().frames[0].0.size(), [1024, 512]);
        assert!(still(b"<svg width=\"2\" height=\"2\"><unclosed").is_err());
    }

    #[test]
    fn fitting_shrinks_to_the_room_and_grows_only_tiny_images() {
        assert_eq!(fit((2000, 1000), vec2(500.0, 420.0)), vec2(500.0, 250.0));
        assert_eq!(fit((300, 900), vec2(500.0, 420.0)), vec2(140.0, 420.0));
        assert_eq!(fit((200, 100), vec2(500.0, 420.0)), vec2(200.0, 100.0));
        assert_eq!(fit((16, 16), vec2(500.0, 420.0)), vec2(96.0, 96.0));
    }

    #[test]
    fn zoomed_pictures_stay_filling_the_view() {
        // 1000 wide in a 400 room: the spot keeps 200 from either edge.
        assert_eq!(
            keep_filled(vec2(0.0, 0.5), vec2(1000.0, 100.0), vec2(400.0, 300.0)),
            vec2(0.2, 0.5)
        );
        assert_eq!(
            keep_filled(vec2(0.9, 0.1), vec2(1000.0, 100.0), vec2(400.0, 300.0)),
            vec2(0.8, 0.5)
        );
        assert_eq!(
            keep_filled(vec2(0.5, 0.5), vec2(1000.0, 1000.0), vec2(400.0, 300.0)),
            vec2(0.5, 0.5)
        );
    }

    #[test]
    fn actual_size_draws_both_versions_at_the_bigger_ones_scale() {
        // The bigger version pixel for pixel; the smaller scaled up into its box.
        assert_eq!(actual((1320, 880), Some((880, 587))), vec2(1320.0, 880.0));
        let small = actual((880, 586), Some((1320, 880)));
        assert_eq!(small, vec2(1320.0, 879.0));
        assert_eq!(actual((300, 200), Some((300, 200))), vec2(300.0, 200.0));
        assert_eq!(actual((300, 200), None), vec2(300.0, 200.0));
    }

    #[test]
    fn scale_labels_say_how_big_a_picture_is_drawn() {
        assert_eq!(scale_label(445.0, 1320), "34%");
        assert_eq!(scale_label(96.0, 16), "6x");
        assert_eq!(scale_label(40.0, 16), "2.5x");
        assert_eq!(scale_label(1320.0, 1320), "actual size");
        assert_eq!(scale_label(1.0, 100_000), "1%");
    }

    #[test]
    fn frames_loop_on_their_end_times() {
        let ctx = egui::Context::default();
        let tex = |_| upload(&ctx, &RgbaImage::new(1, 1));
        let d = Decoded {
            frames: vec![(tex(0), 100), (tex(1), 150), (tex(2), 400)],
            pixels: 3,
            truncated: false,
            partial: false,
        };
        let at: Vec<usize> = [0, 99, 100, 149, 150, 399, 400, 450]
            .iter()
            .map(|&t| d.frame_at(t))
            .collect();
        assert_eq!(at, [0, 0, 1, 1, 2, 2, 0, 0]);
    }

    #[test]
    fn decodes_animations_and_shrinks_big_stills() {
        let ctx = egui::Context::default();
        let big = png(3000, 10, |x, _| [(x % 256) as u8, 0, 0, 255]);
        let d = decode(&ctx, &big).unwrap();
        assert_eq!(d.frames.len(), 1);
        assert_eq!(d.frames[0].0.size(), [2048, 7]);

        let mut gif = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut gif);
            let frame = |c: u8, ms: u32| {
                image::Frame::from_parts(
                    RgbaImage::from_pixel(2, 2, image::Rgba([c, c, c, 255])),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(ms, 1),
                )
            };
            enc.encode_frames([frame(0, 50), frame(255, 0)]).unwrap();
        }
        // The first frame is handed over before the rest are decoded.
        let early = std::cell::RefCell::new(Vec::new());
        let d = decode_with(&ctx, &gif, &|d| early.borrow_mut().push(d)).unwrap();
        let early = early.into_inner();
        assert_eq!(early.len(), 1);
        assert!(early[0].partial && early[0].animated() && early[0].frames.len() == 1);
        assert!(!d.partial);
        assert!(d.animated());
        // A 0 ms delay plays at 100 ms, like browsers do.
        assert_eq!(d.frames.iter().map(|f| f.1).collect::<Vec<_>>(), [50, 150]);
        assert!(decode(&ctx, b"\x89PNG\r\n\x1a\nnot really").is_err());
    }

    #[test]
    fn difference_counts_and_bounds_the_changed_pixels() {
        let ctx = egui::Context::default();
        let a = png(10, 10, |_, _| [10, 20, 30, 255]);
        let b = png(10, 10, |x, y| {
            if (3..5).contains(&x) && y == 7 {
                [255, 0, 0, 255]
            } else {
                [10, 20, 30, 255]
            }
        });
        let d = difference(&ctx, &a, &b).unwrap();
        assert_eq!((d.changed, d.total, d.bounds), (2, 100, Some((3, 7, 2, 1))));
        let same = difference(&ctx, &a, &a.clone()).unwrap();
        assert_eq!((same.changed, same.bounds), (0, None));
        let other = png(5, 5, |_, _| [0, 0, 0, 255]);
        assert!(difference(&ctx, &a, &other).is_err());
    }

    #[test]
    fn the_cache_drops_old_images_past_its_pixel_budget() {
        let ctx = egui::Context::default();
        let mut c = Cache::new();
        let k = |n: usize| Key {
            at: n,
            len: 1,
            sample: 0,
        };
        let big = |px: u64| {
            Slot::Ready(Arc::new(Decoded {
                frames: vec![(upload(&ctx, &RgbaImage::new(1, 1)), 0)],
                pixels: px,
                truncated: false,
                partial: false,
            }))
        };
        c.store(k(1), Slot::Pending);
        c.store(k(1), big(KEEP_PIXELS / 2));
        c.store(k(2), big(KEEP_PIXELS / 2));
        assert_eq!((c.images.len(), c.pixels), (2, KEEP_PIXELS));
        // A third pushes out the oldest; one that's too big alone still stays.
        c.store(k(3), big(KEEP_PIXELS / 4));
        assert!(!c.images.contains(&k(1)));
        c.store(k(4), big(KEEP_PIXELS * 2));
        assert_eq!(c.images.len(), 1);
        assert_eq!(c.pixels, KEEP_PIXELS * 2);
    }

    #[test]
    fn newest_wanted_job_goes_first() {
        let mut c = Cache::new();
        let k = |n: usize| Key {
            at: n,
            len: 1,
            sample: 0,
        };
        let job = |n| Job::Decode(k(n), Arc::from(&b""[..]));
        c.store(k(1), Slot::Pending);
        c.store(k(2), Slot::Pending);
        c.queue = vec![job(1), job(2), job(3)];
        // 3 was dropped from the cache before it ran.
        let next = |c: &mut Cache| match c.next_job() {
            Some(Job::Decode(k, _)) => Some(k.at),
            _ => None,
        };
        assert_eq!(next(&mut c), Some(2));
        assert_eq!(next(&mut c), Some(1));
        assert_eq!(next(&mut c), None);
    }

    #[test]
    fn keys_tell_buffers_apart() {
        let a = vec![1u8; 1000];
        let mut b = a.clone();
        assert_ne!(key(&a), key(&b), "different buffers");
        b[999] = 2;
        let k = key(&b);
        assert_eq!(k.len, 1000);
        assert_ne!(k.sample, key(&a).sample);
    }
}

#[cfg(test)]
mod bench;
