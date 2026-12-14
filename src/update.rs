// SPDX-License-Identifier: GPL-3.0-or-later
//! Self-update system: checks GitHub Releases for newer versions of `verdict`,
//! caches results in `<config_dir>/update.json`, verifies SHA-256 checksums,
//! and atomically replaces the running binary.
//!
//! Configuration in `config.toml`:
//! ```toml
//! [update]
//! check = true   # set to false to silence all update notifications
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Current build version from Cargo.toml.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GitHub repository slug where releases are published.
pub const REPO: &str = "ZamboniL/verdict";

/// How often automatic background checks query GitHub (24 hours).
const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// How long clicking "Later" snoozes the GUI bottom banner (24 hours).
#[cfg(feature = "gui")]
const SNOOZE_SECS: u64 = 24 * 60 * 60;

/// The `[update]` table of `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateConfig {
    /// Whether to check for updates and show notifications (default: `true`).
    pub check: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { check: true }
    }
}

/// Information about a GitHub release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Semver string without leading `v` (e.g. `"0.5.0"`).
    pub version: String,
    /// Git tag (e.g. `"v0.5.0"`).
    pub tag: String,
    /// Web URL of the release page.
    pub release_url: String,
    /// Direct download URL for this platform's archive, if present.
    #[serde(default)]
    pub asset_url: Option<String>,
    /// Direct download URL for the archive's `.sha256` file, if present.
    #[serde(default)]
    pub sha256_url: Option<String>,
}

/// Result of checking GitHub for the latest release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    UpdateAvailable(ReleaseInfo),
}

/// Cached state stored in `<config_dir>/update.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct UpdateCache {
    checked_at: u64,
    latest: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    release_url: String,
    #[serde(default)]
    asset_url: Option<String>,
    #[serde(default)]
    sha256_url: Option<String>,
    #[serde(default)]
    dismissed_until: u64,
}

impl UpdateCache {
    fn to_release_info(&self) -> ReleaseInfo {
        let tag = if self.tag.is_empty() {
            format!("v{}", self.latest)
        } else {
            self.tag.clone()
        };
        let release_url = if self.release_url.is_empty() {
            format!("https://github.com/{REPO}/releases/tag/{tag}")
        } else {
            self.release_url.clone()
        };
        ReleaseInfo {
            version: self.latest.clone(),
            tag,
            release_url,
            asset_url: self.asset_url.clone(),
            sha256_url: self.sha256_url.clone(),
        }
    }
}

/// Parse the `[update]` table out of a whole `config.toml`.
pub fn parse_config(text: &str) -> UpdateConfig {
    let mut cfg = UpdateConfig::default();
    let Ok(v) = text.parse::<toml::Table>() else {
        return cfg;
    };
    let Some(t) = v.get("update").and_then(toml::Value::as_table) else {
        return cfg;
    };
    if let Some(b) = t.get("check").and_then(toml::Value::as_bool) {
        cfg.check = b;
    }
    cfg
}

/// Load `[update]` from the user's `config.toml`.
pub fn load_config() -> UpdateConfig {
    let path = crate::highlight::config_dir().join("config.toml");
    std::fs::read_to_string(path)
        .map(|t| parse_config(&t))
        .unwrap_or_default()
}

/// Set `[update] check = <enabled>` in `config.toml` in place, preserving
/// comments and formatting.
#[cfg(feature = "gui")]
pub fn set_check_enabled(enabled: bool) -> Result<(), String> {
    let dir = crate::highlight::config_dir();
    let file = dir.join("config.toml");
    let existing = std::fs::read_to_string(&file).ok();
    let text = existing
        .clone()
        .unwrap_or_else(|| crate::highlight::EXAMPLE_CONFIG.to_owned());
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("config.toml isn't valid TOML ({e})"))?;
    crate::config::set_toml_value(&mut doc, "update", "check", toml_edit::Value::from(enabled))?;
    let out = doc.to_string();
    if existing.as_deref() == Some(out.as_str()) {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    crate::store::write_atomic(&file, &out).map_err(|e| format!("{}: {e}", file.display()))
}

/// True when environment variables suppress automatic background update checks.
pub fn checks_disabled_by_env() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    set("VERDICT_NO_UPDATE_CHECK")
        || set("VERDICT_SCRIPT")
        || set("VERDICT_SCREENSHOT")
        || set("CI")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    crate::highlight::config_dir().join("update.json")
}

fn read_cache() -> Option<UpdateCache> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_cache(cache: &UpdateCache) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let _ = crate::store::write_atomic(&path, json + "\n");
    }
}

/// True if there is no cache or it is older than [`CHECK_INTERVAL_SECS`].
pub fn cache_is_stale() -> bool {
    let Some(c) = read_cache() else {
        return true;
    };
    now_secs().saturating_sub(c.checked_at) >= CHECK_INTERVAL_SECS
}

/// Cached newer release, if any, ignoring the GUI "Later" snooze (used by CLI).
pub fn cached_available_for_cli() -> Option<ReleaseInfo> {
    let c = read_cache()?;
    if is_newer(CURRENT_VERSION, &c.latest) {
        Some(c.to_release_info())
    } else {
        None
    }
}

/// Cached newer release, respecting the GUI "Later" snooze.
pub fn cached_available() -> Option<ReleaseInfo> {
    let c = read_cache()?;
    if is_newer(CURRENT_VERSION, &c.latest) && now_secs() >= c.dismissed_until {
        Some(c.to_release_info())
    } else {
        None
    }
}

/// Snooze the bottom update banner for 24 hours ("Later").
#[cfg(feature = "gui")]
pub fn snooze_banner() {
    let mut cache = read_cache().unwrap_or_default();
    cache.dismissed_until = now_secs().saturating_add(SNOOZE_SECS);
    write_cache(&cache);
}

/// Print a one-line update notification to stderr if enabled and a newer release
/// is cached, and refresh a stale cache in the background without blocking.
pub fn maybe_print_cli_notice() {
    cleanup_old_exe();
    if checks_disabled_by_env() || !load_config().check {
        return;
    }
    if let Some(info) = cached_available_for_cli() {
        eprintln!(
            "verdict: update available: v{CURRENT_VERSION} -> v{} (run `verdict update` to install, or set [update] check = false to silence)",
            info.version
        );
    }
    if cache_is_stale() {
        std::thread::spawn(|| {
            let _ = check_latest();
        });
    }
}

/// Start an automatic background update check for GUI/TUI if enabled.
/// Returns a receiver that yields at most one [`ReleaseInfo`] when an update is
/// available and not snoozed.
pub fn maybe_check_background(
    wake: impl Fn() + Send + 'static,
) -> Option<mpsc::Receiver<ReleaseInfo>> {
    cleanup_old_exe();
    if checks_disabled_by_env() || !load_config().check {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    if !cache_is_stale() {
        if let Some(info) = cached_available() {
            let _ = tx.send(info);
            return Some(rx);
        }
        return None;
    }
    // If we already have a cached available update (not snoozed), show it right
    // away and still refresh in the background.
    let sent_cached = if let Some(info) = cached_available() {
        let _ = tx.send(info);
        true
    } else {
        false
    };
    std::thread::spawn(move || {
        if let Ok(CheckOutcome::UpdateAvailable(info)) = check_latest()
            && !sent_cached
            && cached_available().is_some()
        {
            let _ = tx.send(info);
            wake();
        }
    });
    Some(rx)
}

fn fetch_latest() -> Result<ReleaseInfo, String> {
    let url = std::env::var("VERDICT_UPDATE_URL")
        .unwrap_or_else(|_| format!("https://github.com/{REPO}/releases/latest"));
    let body = http_get_text(&url)?;
    let info = parse_release_json(&body, current_target())?;

    let prev = read_cache();
    let dismissed_until = match prev {
        Some(p) if p.latest == info.version => p.dismissed_until,
        _ => 0,
    };
    write_cache(&UpdateCache {
        checked_at: now_secs(),
        latest: info.version.clone(),
        tag: info.tag.clone(),
        release_url: info.release_url.clone(),
        asset_url: info.asset_url.clone(),
        sha256_url: info.sha256_url.clone(),
        dismissed_until,
    });

    Ok(info)
}

/// Query GitHub Releases for the latest version, update the local cache, and
/// compare against [`CURRENT_VERSION`].
pub fn check_latest() -> Result<CheckOutcome, String> {
    let info = fetch_latest()?;
    if is_newer(CURRENT_VERSION, &info.version) {
        Ok(CheckOutcome::UpdateAvailable(info))
    } else {
        Ok(CheckOutcome::UpToDate)
    }
}

/// Download, verify, extract, and atomically install `info` over the current
/// executable. Returns the path of the updated executable.
pub fn install_release(info: &ReleaseInfo, on_progress: impl Fn(&str)) -> Result<PathBuf, String> {
    let target = current_target().ok_or_else(|| {
        format!(
            "no prebuilt binary for {}-{}; update from source with `cargo install --git https://github.com/{REPO}`",
            std::env::consts::ARCH,
            std::env::consts::OS
        )
    })?;

    // If cached info lacked asset or checksum URLs, fetch fresh release metadata first.
    let info = if info.asset_url.is_none() || info.sha256_url.is_none() {
        on_progress("Fetching release metadata…");
        fetch_latest()?
    } else {
        info.clone()
    };

    let (asset_url, sha_url) = resolve_release_urls(&info, target)?;
    let archive_name = expected_archive_name(&info.tag, target);

    let tmp = tempfile::tempdir().map_err(|e| format!("could not create temp dir: {e}"))?;
    let archive_path = local_archive_path(tmp.path(), target);

    on_progress(&format!("Downloading {}…", archive_name));
    http_download(&asset_url, &archive_path)?;

    on_progress("Verifying SHA-256 checksum…");
    let sha_text = http_get_text(&sha_url)?;
    let expected = parse_sha256_file(&sha_text)
        .ok_or_else(|| "could not parse SHA-256 checksum file".to_owned())?;
    let data = std::fs::read(&archive_path)
        .map_err(|e| format!("could not read downloaded archive: {e}"))?;
    let actual = sha256_hex(&data);
    if actual != expected {
        return Err(format!(
            "SHA-256 checksum mismatch (expected {expected}, got {actual})"
        ));
    }

    on_progress("Extracting binary…");
    let extract_dir = tmp.path().join("extract");
    std::fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("could not create extract dir: {e}"))?;
    extract_archive(&archive_path, &extract_dir)?;

    let bin_name = if cfg!(windows) {
        "verdict.exe"
    } else {
        "verdict"
    };
    let extracted_bin = find_binary(&extract_dir, bin_name)
        .ok_or_else(|| format!("downloaded archive did not contain `{bin_name}`"))?;

    on_progress("Installing new binary…");
    let exe_path =
        std::env::current_exe().map_err(|e| format!("could not locate current executable: {e}"))?;
    let target_exe = std::fs::canonicalize(&exe_path).unwrap_or(exe_path);
    replace_executable(&extracted_bin, &target_exe)?;

    // Clear dismissed_until and refresh cache timestamp.
    write_cache(&UpdateCache {
        checked_at: now_secs(),
        latest: info.version.clone(),
        tag: info.tag.clone(),
        release_url: info.release_url.clone(),
        asset_url: info.asset_url.clone(),
        sha256_url: info.sha256_url.clone(),
        dismissed_until: 0,
    });

    Ok(target_exe)
}

/// Remove a leftover `.old` executable left behind by a Windows self-update.
pub fn cleanup_old_exe() {
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            let old = old_exe_path(&exe);
            let _ = std::fs::remove_file(old);
        }
    }
}

#[cfg(any(windows, test))]
fn old_exe_path(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

/// Target triple matching `.github/workflows/release.yml`, or `None` if no
/// prebuilt release asset is published for this platform.
pub fn current_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

fn expected_archive_name(tag: &str, target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("verdict-{tag}-{target}.{ext}")
}

/// Fixed local archive filename inside the temporary directory so untrusted
/// release metadata can never influence the local filesystem path.
fn local_archive_path(dir: &Path, target: &str) -> PathBuf {
    let file = if target.contains("windows") {
        "archive.zip"
    } else {
        "archive.tar.gz"
    };
    dir.join(file)
}

/// Reject release tags that could traverse paths, inject options, or embed
/// whitespace/control or shell/URL metacharacters.
fn validate_tag(tag: &str) -> Result<(), String> {
    if tag.is_empty()
        || tag.starts_with(['-', '.'])
        || tag.contains("..")
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return Err(format!("invalid release tag `{tag}`"));
    }
    Ok(())
}

/// Validate an HTTP(S) URL before passing it to `curl`.
fn validate_url(url: &str, require_https: bool) -> Result<(), String> {
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if !require_https && let Some(r) = url.strip_prefix("http://") {
        r
    } else {
        let expected = if require_https {
            "https://"
        } else {
            "http:// or https://"
        };
        return Err(format!("invalid URL `{url}`: expected {expected}"));
    };
    if url
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(format!(
            "invalid URL `{url}`: contains whitespace or control characters"
        ));
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err(format!("invalid URL `{url}`: missing host"));
    }
    Ok(())
}

/// Validate `info` and return `(asset_url, sha256_url)`, failing closed when
/// the SHA-256 checksum URL is missing or any URL/tag is invalid.
fn resolve_release_urls(info: &ReleaseInfo, target: &str) -> Result<(String, String), String> {
    validate_tag(&info.tag)?;
    let archive_name = expected_archive_name(&info.tag, target);
    let asset_url = info.asset_url.clone().unwrap_or_else(|| {
        format!(
            "https://github.com/{REPO}/releases/download/{}/{archive_name}",
            info.tag
        )
    });
    let sha_url = info.sha256_url.as_deref().ok_or_else(|| {
        format!(
            "release {} has no SHA-256 checksum for {target}; refusing to install unverified binary",
            info.tag
        )
    })?;
    validate_url(&asset_url, true)?;
    validate_url(sha_url, true)?;
    Ok((asset_url, sha_url.to_owned()))
}

/// Parse GitHub's `/releases/latest` JSON payload into [`ReleaseInfo`].
fn parse_release_json(body: &str, target: Option<&str>) -> Result<ReleaseInfo, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("invalid GitHub release response: {e}"))?;
    let tag = v["tag_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            if let Some(msg) = v["message"].as_str() {
                format!("GitHub API error: {msg}")
            } else {
                "GitHub release response had no tag_name".to_owned()
            }
        })?
        .to_owned();
    validate_tag(&tag)?;
    let version = tag.strip_prefix('v').unwrap_or(&tag).to_owned();
    let release_url = v["html_url"]
        .as_str()
        .filter(|u| validate_url(u, true).is_ok())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases/tag/{tag}"));

    let (mut asset_url, mut sha256_url) = (None, None);
    if let Some(target) = target {
        let want = expected_archive_name(&tag, target);
        let want_sha = format!("{want}.sha256");
        if let Some(assets) = v["assets"].as_array() {
            for a in assets {
                let Some(name) = a["name"].as_str() else {
                    continue;
                };
                let Some(url) = a["browser_download_url"].as_str() else {
                    continue;
                };
                if name == want {
                    validate_url(url, true)?;
                    asset_url = Some(url.to_owned());
                } else if name == want_sha {
                    validate_url(url, true)?;
                    sha256_url = Some(url.to_owned());
                }
            }
        } else {
            // `github.com/<repo>/releases/latest` (Accept: application/json)
            // doesn't list assets, so derive the deterministic release URLs.
            asset_url = Some(format!(
                "https://github.com/{REPO}/releases/download/{tag}/{want}"
            ));
            sha256_url = Some(format!(
                "https://github.com/{REPO}/releases/download/{tag}/{want_sha}"
            ));
        }
    }

    Ok(ReleaseInfo {
        version,
        tag,
        release_url,
        asset_url,
        sha256_url,
    })
}

fn build_curl_get_cmd(url: &str) -> Result<Command, String> {
    validate_url(url, false)?;
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "-H",
        "Accept: application/json",
        "-H",
        &format!("User-Agent: verdict/{CURRENT_VERSION}"),
        "--",
        url,
    ]);
    Ok(cmd)
}

fn http_get_text(url: &str) -> Result<String, String> {
    let out = build_curl_get_cmd(url)?
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("curl exited with {}", out.status)
        } else {
            err
        });
    }
    String::from_utf8(out.stdout).map_err(|e| format!("response was not UTF-8: {e}"))
}

fn build_curl_download_cmd(url: &str, dest: &Path) -> Result<Command, String> {
    validate_url(url, false)?;
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--connect-timeout",
        "10",
        "--max-time",
        "180",
        "-H",
        &format!("User-Agent: verdict/{CURRENT_VERSION}"),
        "-o",
    ])
    .arg(dest)
    .arg("--")
    .arg(url);
    Ok(cmd)
}

fn http_download(url: &str, dest: &Path) -> Result<(), String> {
    let out = build_curl_download_cmd(url, dest)?
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("download failed (curl exited with {})", out.status)
        } else {
            format!("download failed: {err}")
        });
    }
    Ok(())
}

/// Build the Windows PowerShell `Expand-Archive` fallback command, passing
/// paths via environment variables so spaces and PowerShell metacharacters are
/// never parsed as script tokens.
fn powershell_expand_archive_cmd(archive: &Path, dest: &Path) -> Command {
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Expand-Archive -Force -LiteralPath $env:VERDICT_ARCHIVE -DestinationPath $env:VERDICT_DEST",
    ])
    .env("VERDICT_ARCHIVE", archive)
    .env("VERDICT_DEST", dest);
    cmd
}

fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    let is_zip = archive
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if is_zip && cfg!(windows) {
        // Windows 10+ ships bsdtar (`tar.exe`), which extracts `.zip` natively.
        let tar_ok = Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .stderr(Stdio::piped())
            .output()
            .is_ok_and(|o| o.status.success());
        if tar_ok {
            return Ok(());
        }
        // Fallback to PowerShell Expand-Archive.
        let out = powershell_expand_archive_cmd(archive, dest)
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("could not extract archive: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "could not extract zip: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return Ok(());
    }

    let flag = if is_zip { "-xf" } else { "-xzf" };
    let out = Command::new("tar")
        .arg(flag)
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn find_binary(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
        if p.is_dir()
            && let Some(found) = find_binary(&p, name)
        {
            return Some(found);
        }
    }
    None
}

fn replace_executable(new_bin: &Path, target: &Path) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("invalid executable path: {}", target.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let staged = parent.join(format!(".verdict-update-{}.tmp", std::process::id()));
        std::fs::copy(new_bin, &staged).map_err(|e| {
            format!(
                "could not write to {} ({e}); try running with write permission to that directory",
                parent.display()
            )
        })?;
        if let Err(e) = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)) {
            let _ = std::fs::remove_file(&staged);
            return Err(format!("could not set executable permissions: {e}"));
        }
        if let Err(e) = std::fs::rename(&staged, target) {
            let _ = std::fs::remove_file(&staged);
            return Err(format!("could not replace {} ({e})", target.display()));
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let staged = parent.join(format!(".verdict-update-{}.exe", std::process::id()));
        std::fs::copy(new_bin, &staged).map_err(|e| {
            format!(
                "could not write to {} ({e}); check write permission to that directory",
                parent.display()
            )
        })?;
        let old = old_exe_path(target);
        let _ = std::fs::remove_file(&old);
        if let Err(e) = std::fs::rename(target, &old) {
            let _ = std::fs::remove_file(&staged);
            return Err(format!(
                "could not move running executable {} aside ({e})",
                target.display()
            ));
        }
        if let Err(e) = std::fs::rename(&staged, target) {
            // Try to restore the original executable on failure.
            let _ = std::fs::rename(&old, target);
            let _ = std::fs::remove_file(&staged);
            return Err(format!(
                "could not move new executable into {} ({e})",
                target.display()
            ));
        }
        Ok(())
    }
}

/// Parse the 64-character lowercase hex digest from a `sha256sum` / `shasum` file.
fn parse_sha256_file(text: &str) -> Option<String> {
    let tok = text.split_whitespace().next()?;
    if tok.len() == 64 && tok.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(tok.to_ascii_lowercase())
    } else {
        None
    }
}

/// Compare two semver strings (`current`, `candidate`). Returns `true` when
/// `candidate` is strictly newer than `current`.
pub fn is_newer(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                // A stable release is newer than a prerelease of the same version.
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            })
    }
}

/// SemVer 2.0.0 §11.4 prerelease precedence: dot-separated identifiers compared
/// left-to-right, numeric identifiers numerically (and lower than non-numeric),
/// shorter identifier lists lower when all preceding identifiers are equal.
fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_ids = a.split('.');
    let mut b_ids = b.split('.');
    loop {
        match (a_ids.next(), b_ids.next()) {
            (Some(ai), Some(bi)) => match cmp_prerelease_id(ai, bi) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            },
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, None) => return std::cmp::Ordering::Equal,
        }
    }
}

fn is_numeric_prerelease_id(s: &str) -> bool {
    s == "0"
        || (s.starts_with(|c: char| c.is_ascii_digit() && c != '0')
            && s.bytes().all(|b| b.is_ascii_digit()))
}

fn cmp_prerelease_id(a: &str, b: &str) -> std::cmp::Ordering {
    match (is_numeric_prerelease_id(a), is_numeric_prerelease_id(b)) {
        (true, true) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => a.cmp(b),
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(s: &str) -> Option<Semver> {
    let s = s.trim().strip_prefix('v').unwrap_or(s.trim());
    let s = s.split('+').next()?;
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
        Some(_) => return None,
        None => (s, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Semver {
        major,
        minor,
        patch,
        pre,
    })
}

/// Pure-Rust SHA-256 (FIPS 180-4) returning a lowercase 64-char hex string.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering_and_prefixes() {
        assert!(is_newer("0.4.1", "0.4.2"));
        assert!(is_newer("0.4.1", "v0.5.0"));
        assert!(is_newer("0.9.0", "0.10.0"));
        assert!(is_newer("0.5.0-rc.1", "0.5.0"));
        assert!(!is_newer("0.5.0", "0.5.0"));
        assert!(!is_newer("0.5.0", "0.4.9"));
        assert!(!is_newer("0.5.0", "0.5.0-rc.1"));
        assert!(!is_newer("0.4.1", "not-a-version"));
    }

    #[test]
    fn parses_update_config() {
        assert!(parse_config("").check);
        assert!(parse_config("[ui]\nmode = \"gui\"").check);
        assert!(!parse_config("[update]\ncheck = false\n").check);
        assert!(parse_config("[update]\ncheck = true\n").check);
    }

    #[test]
    fn parses_github_release_json() {
        let json = r#"{
            "tag_name": "v0.5.0",
            "html_url": "https://github.com/ZamboniL/verdict/releases/tag/v0.5.0",
            "assets": [
                {
                    "name": "verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz",
                    "browser_download_url": "https://example.test/linux.tar.gz"
                },
                {
                    "name": "verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz.sha256",
                    "browser_download_url": "https://example.test/linux.tar.gz.sha256"
                },
                {
                    "name": "verdict-v0.5.0-x86_64-pc-windows-msvc.zip",
                    "browser_download_url": "https://example.test/win.zip"
                }
            ]
        }"#;
        let linux = parse_release_json(json, Some("x86_64-unknown-linux-gnu")).unwrap();
        assert_eq!(linux.version, "0.5.0");
        assert_eq!(linux.tag, "v0.5.0");
        assert_eq!(
            linux.asset_url.as_deref(),
            Some("https://example.test/linux.tar.gz")
        );
        assert_eq!(
            linux.sha256_url.as_deref(),
            Some("https://example.test/linux.tar.gz.sha256")
        );

        let win = parse_release_json(json, Some("x86_64-pc-windows-msvc")).unwrap();
        assert_eq!(
            win.asset_url.as_deref(),
            Some("https://example.test/win.zip")
        );
        assert!(win.sha256_url.is_none());

        // Web endpoint (`github.com/<repo>/releases/latest` with Accept: application/json)
        // omits `assets` and derives deterministic download URLs.
        let web = parse_release_json(r#"{"tag_name":"v0.5.0"}"#, Some("x86_64-unknown-linux-gnu"))
            .unwrap();
        assert_eq!(web.version, "0.5.0");
        assert_eq!(
            web.asset_url.as_deref(),
            Some(
                "https://github.com/ZamboniL/verdict/releases/download/v0.5.0/verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz"
            )
        );
        assert_eq!(
            web.sha256_url.as_deref(),
            Some(
                "https://github.com/ZamboniL/verdict/releases/download/v0.5.0/verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz.sha256"
            )
        );
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parses_sha256_checksum_files() {
        let hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            parse_sha256_file(&format!(
                "{hash}  verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz\n"
            ))
            .as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_file(&hash.to_ascii_uppercase()).as_deref(),
            Some(hash)
        );
        assert!(parse_sha256_file("not-a-hash").is_none());
    }

    #[test]
    fn old_exe_path_appends_suffix() {
        assert_eq!(
            old_exe_path(Path::new("C:\\bin\\verdict.exe")),
            PathBuf::from("C:\\bin\\verdict.exe.old")
        );
    }

    #[test]
    fn semver_prerelease_follows_semver_2_0_0() {
        // Multi-digit numeric prerelease identifiers compare numerically.
        assert!(is_newer("0.5.0-rc.2", "0.5.0-rc.10"));
        assert!(!is_newer("0.5.0-rc.10", "0.5.0-rc.2"));
        assert!(is_newer("0.5.0-rc.100", "0.5.0-rc.999999999999999999999"));

        // Canonical SemVer 2.0.0 §11.4 precedence chain.
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for (i, a) in chain.iter().enumerate() {
            for (j, b) in chain.iter().enumerate() {
                assert_eq!(
                    is_newer(a, b),
                    i < j,
                    "expected is_newer({a:?}, {b:?}) == {}",
                    i < j
                );
            }
        }

        // Empty prerelease after `-` is rejected.
        assert!(parse_semver("1.0.0-").is_none());
    }

    #[test]
    fn powershell_expand_archive_passes_paths_via_env() {
        let archive = Path::new(r"C:\Users\Jane Doe\Temp\a; $(calc)\archive.zip");
        let dest = Path::new(r"C:\Users\Jane Doe\Temp\out & dir\extract");
        let cmd = powershell_expand_archive_cmd(archive, dest);

        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Expand-Archive -Force -LiteralPath $env:VERDICT_ARCHIVE -DestinationPath $env:VERDICT_DEST",
            ]
        );
        // Neither path is interpolated into the PowerShell command arguments.
        assert!(
            !args
                .iter()
                .any(|a| a.contains("Jane Doe") || a.contains("calc"))
        );

        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_os_string(), v?.to_os_string())))
            .collect();
        assert_eq!(
            envs.get(std::ffi::OsStr::new("VERDICT_ARCHIVE")),
            Some(&archive.as_os_str().to_os_string())
        );
        assert_eq!(
            envs.get(std::ffi::OsStr::new("VERDICT_DEST")),
            Some(&dest.as_os_str().to_os_string())
        );
    }

    #[test]
    fn resolve_release_urls_requires_sha256_and_https() {
        let target = "x86_64-unknown-linux-gnu";
        let base = ReleaseInfo {
            version: "0.5.0".to_owned(),
            tag: "v0.5.0".to_owned(),
            release_url: "https://github.com/ZamboniL/verdict/releases/tag/v0.5.0".to_owned(),
            asset_url: Some("https://example.test/verdict.tar.gz".to_owned()),
            sha256_url: Some("https://example.test/verdict.tar.gz.sha256".to_owned()),
        };

        assert_eq!(
            resolve_release_urls(&base, target).unwrap(),
            (
                "https://example.test/verdict.tar.gz".to_owned(),
                "https://example.test/verdict.tar.gz.sha256".to_owned()
            )
        );

        let no_sha = ReleaseInfo {
            sha256_url: None,
            ..base.clone()
        };
        assert!(resolve_release_urls(&no_sha, target).is_err());

        let http_asset = ReleaseInfo {
            asset_url: Some("http://example.test/verdict.tar.gz".to_owned()),
            ..base.clone()
        };
        assert!(resolve_release_urls(&http_asset, target).is_err());

        let http_sha = ReleaseInfo {
            sha256_url: Some("http://example.test/verdict.tar.gz.sha256".to_owned()),
            ..base.clone()
        };
        assert!(resolve_release_urls(&http_sha, target).is_err());

        let bad_tag = ReleaseInfo {
            tag: "../../evil".to_owned(),
            ..base
        };
        assert!(resolve_release_urls(&bad_tag, target).is_err());
    }

    #[test]
    fn rejects_invalid_tags_and_uses_fixed_local_archive_name() {
        for bad in [
            "../evil",
            "v0.5.0/../../evil",
            "release/v0.5.0",
            r"v0.5.0\evil",
            "v0.5.0;whoami",
            "v0.5.0 $(calc)",
            "-v0.5.0",
            ".v0.5.0",
            "v0.5.0\n",
        ] {
            let json = serde_json::json!({ "tag_name": bad }).to_string();
            assert!(
                parse_release_json(&json, Some("x86_64-unknown-linux-gnu")).is_err(),
                "expected tag {bad:?} to be rejected"
            );
        }

        // Valid tags with prerelease / build metadata pass.
        assert!(
            parse_release_json(
                r#"{"tag_name":"v0.5.0-rc.1+build.42"}"#,
                Some("x86_64-unknown-linux-gnu")
            )
            .is_ok()
        );

        // Non-HTTPS asset URL in release JSON is rejected.
        let bad_asset = r#"{
            "tag_name": "v0.5.0",
            "assets": [{
                "name": "verdict-v0.5.0-x86_64-unknown-linux-gnu.tar.gz",
                "browser_download_url": "file:///etc/passwd"
            }]
        }"#;
        assert!(parse_release_json(bad_asset, Some("x86_64-unknown-linux-gnu")).is_err());

        // Local archive path never embeds tag_name.
        let tmp = Path::new("/tmp/verdict-test");
        assert_eq!(
            local_archive_path(tmp, "x86_64-pc-windows-msvc"),
            tmp.join("archive.zip")
        );
        assert_eq!(
            local_archive_path(tmp, "x86_64-unknown-linux-gnu"),
            tmp.join("archive.tar.gz")
        );
    }

    #[test]
    fn curl_commands_validate_urls_and_terminate_options() {
        for bad in [
            "file:///etc/passwd",
            "ftp://example.test/a",
            "-K",
            "--config=/etc/passwd",
            "https://",
            "http://",
            "https://example.test/a b",
            "https://example.test/a\nb",
        ] {
            assert!(
                build_curl_get_cmd(bad).is_err(),
                "expected GET to reject {bad:?}"
            );
            assert!(
                build_curl_download_cmd(bad, Path::new("out.bin")).is_err(),
                "expected download to reject {bad:?}"
            );
        }

        let url = "http://127.0.0.1:8080/latest.json";
        let get_args: Vec<_> = build_curl_get_cmd(url)
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(get_args.last().map(String::as_str), Some(url));
        assert_eq!(
            get_args.get(get_args.len() - 2).map(String::as_str),
            Some("--")
        );
        assert!(get_args.windows(2).any(|w| w == ["--proto", "=http,https"]));
        assert!(
            get_args
                .windows(2)
                .any(|w| w == ["--proto-redir", "=http,https"])
        );

        let dl_url = "https://example.test/archive.tar.gz";
        let dl_args: Vec<_> = build_curl_download_cmd(dl_url, Path::new("out.tar.gz"))
            .unwrap()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(dl_args.last().map(String::as_str), Some(dl_url));
        assert_eq!(
            dl_args.get(dl_args.len() - 2).map(String::as_str),
            Some("--")
        );
    }
}
