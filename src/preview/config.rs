// SPDX-License-Identifier: GPL-3.0-or-later
//! The `[preview]` table of config.toml.
//!
//! ```toml
//! [preview]
//! images = true   # draw changed images and GIFs in the window
//! max_mb = 32     # files bigger than this get only the summary line
//! video = false   # run ffprobe and ffmpeg on changed videos
//! ffmpeg = "/opt/homebrew/bin/ffmpeg"   # when it isn't on PATH
//! ```

use std::sync::{PoisonError, RwLock};

/// What `[preview]` sets.
#[derive(Clone, Debug, PartialEq, Eq)]
// The terminal only reads the video settings.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub struct PreviewConfig {
    /// Draw changed images in the window.
    pub images: bool,
    /// Files with a side bigger than this many megabytes aren't decoded.
    pub max_mb: usize,
    /// Describe changed videos with ffprobe, and show frames from them with
    /// ffmpeg. Off unless asked for: it runs those tools on files the agent wrote.
    pub video: bool,
    /// Where ffmpeg is, when it isn't on `PATH`. ffprobe is looked for beside it.
    pub ffmpeg: Option<String>,
}

impl PreviewConfig {
    /// [`Self::max_mb`] in bytes.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn max_bytes(&self) -> usize {
        self.max_mb.saturating_mul(1_000_000)
    }
}

/// `max_mb` when it isn't set.
pub const DEFAULT_MAX_MB: usize = 32;

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            images: true,
            max_mb: DEFAULT_MAX_MB,
            video: false,
            ffmpeg: None,
        }
    }
}

/// `[preview]` from the text of config.toml, with defaults for what's missing or
/// invalid.
pub fn parse(text: &str) -> PreviewConfig {
    let mut c = PreviewConfig::default();
    let table = text.parse::<toml::Table>().unwrap_or_default();
    let Some(p) = table.get("preview").and_then(toml::Value::as_table) else {
        return c;
    };
    if let Some(b) = p.get("images").and_then(toml::Value::as_bool) {
        c.images = b;
    }
    if let Some(mb) = p.get("max_mb").and_then(toml::Value::as_integer)
        && let Ok(mb) = usize::try_from(mb)
    {
        c.max_mb = mb;
    }
    if let Some(b) = p.get("video").and_then(toml::Value::as_bool) {
        c.video = b;
    }
    c.ffmpeg = p
        .get("ffmpeg")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    c
}

/// The settings in use, loaded the first time they're asked for.
static CURRENT: RwLock<Option<PreviewConfig>> = RwLock::new(None);

/// `[preview]` as it is now: from config.toml, or as Settings last saved it.
/// Tests get the defaults, whatever the user's config says.
pub fn current() -> PreviewConfig {
    if let Some(c) = &*CURRENT.read().unwrap_or_else(PoisonError::into_inner) {
        return c.clone();
    }
    let c = if cfg!(test) {
        PreviewConfig::default()
    } else {
        load()
    };
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(c.clone());
    c
}

/// Use `c` from now on, as Settings just saved it.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn set(c: PreviewConfig) {
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(c);
}

/// `[preview]` from the user's config.toml.
pub fn load() -> PreviewConfig {
    let path = crate::highlight::config_dir().join("config.toml");
    std::fs::read_to_string(path)
        .map(|t| parse(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_table_and_falls_back_to_defaults() {
        assert_eq!(parse(""), PreviewConfig::default());
        let c = parse("[preview]\nimages = false\nmax_mb = 5\n");
        assert!(!c.images);
        assert_eq!((c.max_mb, c.max_bytes()), (5, 5_000_000));
        // Wrong types and negative sizes are ignored.
        let c = parse("[preview]\nimages = \"no\"\nmax_mb = -1\nffmpeg = \" \"\n");
        assert_eq!(c, PreviewConfig::default());
        let c = parse("[preview]\nvideo = true\nffmpeg = \"/opt/ff/ffmpeg\"\n");
        assert!(c.video);
        assert_eq!(c.ffmpeg.as_deref(), Some("/opt/ff/ffmpeg"));
    }
}
