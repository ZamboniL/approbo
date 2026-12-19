// SPDX-License-Identifier: GPL-3.0-or-later
//! The performance suite: `cargo bench --bench perf`.
//!
//! It runs the optimized `approbo` binary in bench mode (`APPROBO_BENCH`, see
//! `src/perf.rs`) on large diffs, in the terminal interface and in the window,
//! several times each, and prints the median of every measurement. Save a run as a
//! baseline and later runs compare with it:
//!
//! ```sh
//! cargo bench --bench perf -- --save main        # on the commit to compare with
//! cargo bench --bench perf -- --baseline main    # after a change
//! ```
//!
//! Options (after `--`):
//!
//! - `--ui tui|gui|all`: which interfaces to run (default `all`; the window is
//!   skipped without a display).
//! - `--fixture synthetic|approbo|all`: which diffs to review (default `all`).
//!   `synthetic` is a generated repository with a large, varied diff. `approbo` is
//!   this repository's own history, 20 commits up to a fixed commit.
//! - `--runs N`: runs per interface and fixture (default 3).
//! - `--save NAME`: save the results as baseline `NAME`.
//! - `--baseline NAME`: compare with baseline `NAME` (or a path to a results file).
//!
//! Results and baselines go to `target/perf/`. They are only comparable on the
//! same machine, under similar load.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const BIN: &str = env!("CARGO_BIN_EXE_approbo");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The commit the `approbo` fixture reviews the 20 commits up to. Fixed, so the
/// fixture is the same diff on every branch.
const APPROBO_PIN: &str = "5cebd87";

/// Bumped when the synthetic repository's generator changes, so a stale copy is
/// rebuilt.
const SYNTHETIC_VERSION: u32 = 1;

/// A change smaller than this (in percent) is never called faster or slower.
const MIN_CHANGE_PCT: f64 = 10.0;

struct Args {
    uis: Vec<&'static str>,
    fixtures: Vec<&'static str>,
    runs: usize,
    save: Option<String>,
    baseline: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        uis: vec!["tui", "gui"],
        fixtures: vec!["synthetic", "approbo"],
        runs: 3,
        save: None,
        baseline: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            // cargo bench passes this to every bench target.
            "--bench" => {}
            "--ui" => {
                a.uis = match val()?.as_str() {
                    "tui" => vec!["tui"],
                    "gui" => vec!["gui"],
                    "all" => vec!["tui", "gui"],
                    v => return Err(format!("--ui: unknown interface `{v}`")),
                }
            }
            "--fixture" => {
                a.fixtures = match val()?.as_str() {
                    "synthetic" => vec!["synthetic"],
                    "approbo" => vec!["approbo"],
                    "all" => vec!["synthetic", "approbo"],
                    v => return Err(format!("--fixture: unknown fixture `{v}`")),
                }
            }
            "--runs" => {
                a.runs = val()?
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("--runs takes a number above 0")?;
            }
            "--save" => a.save = Some(val()?),
            "--baseline" => a.baseline = Some(val()?),
            "-h" | "--help" => {
                println!("{}", HELP.trim());
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument `{other}` (try --help)")),
        }
    }
    Ok(a)
}

const HELP: &str = "
cargo bench --bench perf -- [--ui tui|gui|all] [--fixture synthetic|approbo|all]
                            [--runs N] [--save NAME] [--baseline NAME]
";

fn main() {
    if let Err(e) = run() {
        eprintln!("perf: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let dir = perf_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let baseline = args.baseline.as_deref().map(load_baseline).transpose()?;

    if args.uis.contains(&"gui") && has_display() {
        probe_gpu(&dir);
    }
    let mut results = Map::new();
    for fixture in &args.fixtures {
        let Some((repo, range)) = prepare_fixture(fixture, &dir)? else {
            continue;
        };
        for ui in &args.uis {
            if *ui == "gui" && !has_display() {
                eprintln!("perf: no display, skipping the window");
                continue;
            }
            let key = format!("{fixture}/{ui}");
            eprintln!("perf: {key}: {} run(s)", args.runs);
            let mut samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();
            let mut skipped = false;
            for i in 0..args.runs {
                match run_once(&repo, &range, ui, &dir)? {
                    Some(m) => {
                        for (k, v) in m {
                            samples.entry(k).or_default().push(v);
                        }
                    }
                    None => {
                        skipped = true;
                        break;
                    }
                }
                eprint!("perf: {key}: run {} done\r", i + 1);
            }
            eprintln!();
            if skipped {
                continue;
            }
            let metrics: Map<String, Value> =
                samples.into_iter().map(|(k, v)| (k, stats(v))).collect();
            let base = baseline.as_ref().and_then(|(b, version)| {
                let now = SCENARIO.load(Ordering::Relaxed);
                if *version != now {
                    eprintln!(
                        "perf: the baseline ran bench script v{version} and this build runs v{now}; not comparing"
                    );
                    return None;
                }
                b.get(&key)
            });
            print_table(&key, &metrics, base);
            results.insert(key, Value::Object(metrics));
        }
    }

    let doc = json!({
        "scenario_version": SCENARIO.load(Ordering::Relaxed),
        "commit": git_describe(),
        "runs": args.runs,
        "results": results,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    let last = dir.join("last.json");
    std::fs::write(&last, &text).map_err(|e| e.to_string())?;
    eprintln!("perf: results saved to {}", last.display());
    if let Some(name) = &args.save {
        let b = dir.join("baselines");
        std::fs::create_dir_all(&b).map_err(|e| e.to_string())?;
        let p = b.join(format!("{name}.json"));
        std::fs::write(&p, &text).map_err(|e| e.to_string())?;
        eprintln!("perf: saved as baseline `{name}` ({})", p.display());
    }
    Ok(())
}

fn perf_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(ROOT).join("target"))
        .join("perf")
}

fn has_display() -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        return true;
    }
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// The bench script's version, from the binary's own results (`SCENARIO_VERSION`
/// in `src/perf.rs`), so the driver never disagrees with the binary.
static SCENARIO: AtomicU64 = AtomicU64::new(0);

fn git_describe() -> String {
    let out = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(ROOT)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let head = out(&["rev-parse", "--short", "HEAD"]);
    let dirty = !out(&["status", "--porcelain", "--untracked-files=no"]).is_empty();
    if dirty { format!("{head}+dirty") } else { head }
}

// --- Running the binary -------------------------------------------------------

/// Run approbo's GPU probe (`src/gpu.rs`) in the bench's home before any window
/// opens, so every run draws the way the user's windows would, not only the runs
/// after a probe in the background caught up. Says which renderer it found.
fn probe_gpu(dir: &Path) {
    let config = dir.join("home").join(".config");
    // `--version`, so a build without the probe only prints its version.
    let _ = Command::new(BIN)
        .arg("--version")
        .env("APPROBO_GL_PROBE", "1")
        .env("XDG_CONFIG_HOME", &config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let found = std::fs::read_to_string(config.join("approbo").join("gpu.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    if let Some(r) = found {
        eprintln!(
            "perf: window renderer: {} ({})",
            r["renderer"].as_str().unwrap_or("?"),
            if r["gpu"] == json!(true) {
                "GPU"
            } else {
                "CPU"
            }
        );
    }
}

/// Run one review in bench mode. Returns its measurements, flattened, or `None`
/// when this build can't run that interface.
fn run_once(
    repo: &Path,
    range: &str,
    ui: &str,
    dir: &Path,
) -> Result<Option<BTreeMap<String, f64>>, String> {
    let out = dir.join("run.json");
    let _ = std::fs::remove_file(&out);
    let home = dir.join("home");
    std::fs::create_dir_all(home.join(".config")).map_err(|e| e.to_string())?;
    let mut c = Command::new(BIN);
    c.arg(format!("--{ui}"))
        .arg(range)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("APPROBO_BENCH", &out)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("APPDATA", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("APPROBO_NO_UPDATE_CHECK", "1")
        .env("APPROBO_NO_SETUP_CHECK", "1");
    for var in [
        "APPROBO_UI",
        "APPROBO_SCRIPT",
        "APPROBO_SCREENSHOT",
        "APPROBO_KEYS",
        "APPROBO_DISABLE",
        "APPROBO_INBOX",
        "APPROBO_SESSION",
        "CLAUDECODE",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "TMUX",
    ] {
        c.env_remove(var);
    }
    let t = Instant::now();
    let o = c.output().map_err(|e| format!("can't run {BIN}: {e}"))?;
    let wall = t.elapsed().as_secs_f64() * 1000.0;
    let stderr = String::from_utf8_lossy(&o.stderr);
    if stderr.contains("built without the") {
        eprintln!("perf: this build has no {ui} interface, skipping it");
        return Ok(None);
    }
    if !o.status.success() {
        return Err(format!("approbo --{ui} {range} failed: {}", stderr.trim()));
    }
    let text = std::fs::read_to_string(&out)
        .map_err(|e| format!("approbo wrote no results ({e}): {}", stderr.trim()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if let Some(n) = v["scenario_version"].as_u64() {
        SCENARIO.store(n, Ordering::Relaxed);
    }
    let mut m = flatten(&v);
    m.insert("process.wall_ms".into(), wall);
    Ok(Some(m))
}

/// Turn one run's results into `name -> value`, keeping what's worth comparing.
fn flatten(v: &Value) -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    if let Some(marks) = v["marks"].as_object() {
        for (k, x) in marks {
            if let Some(x) = x.as_f64() {
                m.insert(format!("startup.{k}_ms"), x);
            }
        }
    }
    if let Some(phases) = v["phases"].as_object() {
        for (k, p) in phases {
            for stat in ["mean", "p50", "p95", "max"] {
                if let Some(x) = p[stat].as_f64() {
                    m.insert(format!("frame.{k}.{stat}"), x);
                }
            }
        }
    }
    if let Some(info) = v["info"].as_object() {
        for (k, x) in info {
            if let Some(x) = x.as_f64() {
                m.insert(format!("info.{k}"), x);
            }
        }
    }
    if let Some(x) = v["peak_rss_mb"].as_f64() {
        m.insert("process.peak_rss_mb".into(), x);
    }
    m
}

fn stats(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let median = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    };
    json!({ "median": median, "min": v[0], "max": v[n - 1], "samples": v })
}

// --- Comparing ----------------------------------------------------------------

fn load_baseline(name: &str) -> Result<(Map<String, Value>, u64), String> {
    let as_path = Path::new(name);
    let p = if as_path.extension().is_some_and(|e| e == "json") {
        as_path.to_path_buf()
    } else {
        perf_dir().join("baselines").join(format!("{name}.json"))
    };
    let text = std::fs::read_to_string(&p).map_err(|e| format!("baseline {}: {e}", p.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    eprintln!(
        "perf: comparing with baseline `{name}` (commit {}, scenario v{})",
        v["commit"].as_str().unwrap_or("?"),
        v["scenario_version"]
    );
    Ok((
        v["results"].as_object().cloned().unwrap_or_default(),
        v["scenario_version"].as_u64().unwrap_or(0),
    ))
}

/// Which way `metric` should go: lower is better for times and memory; the
/// informational counts don't get a verdict.
fn judged(metric: &str) -> bool {
    !metric.starts_with("info.") || metric.ends_with("_ms")
}

fn print_table(key: &str, metrics: &Map<String, Value>, base: Option<&Value>) {
    println!("\n== {key} ==");
    if base.is_some() {
        println!(
            "{:<34} {:>11} {:>21} {:>11} {:>8}",
            "metric", "median", "range", "baseline", "change"
        );
    } else {
        println!("{:<34} {:>11} {:>21}", "metric", "median", "range");
    }
    for (name, s) in metrics {
        let med = s["median"].as_f64().unwrap_or(0.0);
        let range = format!(
            "{}–{}",
            fmt(s["min"].as_f64().unwrap_or(0.0)),
            fmt(s["max"].as_f64().unwrap_or(0.0))
        );
        let Some(b) = base.and_then(|b| b.get(name)) else {
            let missing = if base.is_some() { "  (new)" } else { "" };
            println!("{name:<34} {:>11} {range:>21}{missing}", fmt(med));
            continue;
        };
        let bmed = b["median"].as_f64().unwrap_or(0.0);
        let pct = if bmed.abs() < f64::EPSILON {
            0.0
        } else {
            (med - bmed) / bmed * 100.0
        };
        let approbo = approbo(s, b, pct, judged(name));
        println!(
            "{name:<34} {:>11} {range:>21} {:>11} {:>+7.1}% {approbo}",
            fmt(med),
            fmt(bmed),
            pct
        );
    }
}

/// `slower` or `faster` when the change is bigger than [`MIN_CHANGE_PCT`] and the
/// two runs' ranges don't overlap, so noise alone isn't called a change.
fn approbo(cur: &Value, base: &Value, pct: f64, judged: bool) -> &'static str {
    if !judged || pct.abs() < MIN_CHANGE_PCT {
        return "";
    }
    let f = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
    let apart = f(cur, "min") > f(base, "max") || f(cur, "max") < f(base, "min");
    match (apart, pct > 0.0) {
        (false, _) => "~ noise",
        (true, true) => "SLOWER",
        (true, false) => "faster",
    }
}

fn fmt(x: f64) -> String {
    if x.abs() >= 100.0 {
        format!("{x:.0}")
    } else {
        format!("{x:.2}")
    }
}

// --- Fixtures -----------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "perf")
        .env("GIT_AUTHOR_EMAIL", "perf@example.com")
        .env("GIT_COMMITTER_NAME", "perf")
        .env("GIT_COMMITTER_EMAIL", "perf@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

/// The repository and range a fixture reviews, building it the first time.
/// `None` when it can't be built here.
fn prepare_fixture(name: &str, dir: &Path) -> Result<Option<(PathBuf, String)>, String> {
    let fixtures = dir.join("fixtures");
    std::fs::create_dir_all(&fixtures).map_err(|e| e.to_string())?;
    match name {
        "synthetic" => {
            let repo = fixtures.join(format!("synthetic-v{SYNTHETIC_VERSION}"));
            if !repo.join(".git").join("refs/tags/head").exists() {
                eprintln!("perf: generating the synthetic repository");
                let tmp = fixtures.join("synthetic.tmp");
                let _ = std::fs::remove_dir_all(&tmp);
                let _ = std::fs::remove_dir_all(&repo);
                synthetic::build(&tmp)?;
                std::fs::rename(&tmp, &repo).map_err(|e| e.to_string())?;
            }
            Ok(Some((repo, "base..head".into())))
        }
        "approbo" => {
            let Ok(pin) = git(
                Path::new(ROOT),
                &[
                    "rev-parse",
                    "--verify",
                    &format!("{APPROBO_PIN}^{{commit}}"),
                ],
            ) else {
                eprintln!(
                    "perf: commit {APPROBO_PIN} isn't in this clone, skipping the approbo fixture"
                );
                return Ok(None);
            };
            if git(
                Path::new(ROOT),
                &["rev-parse", "--verify", &format!("{pin}~20")],
            )
            .is_err()
            {
                eprintln!(
                    "perf: the history before {APPROBO_PIN} is missing (a shallow clone?), skipping the approbo fixture"
                );
                return Ok(None);
            }
            let repo = fixtures.join("approbo");
            if !repo.join(".git").exists() {
                eprintln!("perf: cloning this repository for the approbo fixture");
                git(
                    &fixtures,
                    &["clone", "-q", "--shared", "--no-checkout", ROOT, "approbo"],
                )?;
            }
            // The review only reads commits, but a checkout keeps `approbo` on familiar
            // ground (a work tree, files on disk).
            if git(&repo, &["rev-parse", "HEAD"]).ok().as_deref() != Some(pin.as_str()) {
                git(&repo, &["checkout", "-q", "--detach", &pin])?;
            }
            Ok(Some((repo, format!("{pin}~20..{pin}"))))
        }
        _ => unreachable!(),
    }
}

/// A generated repository whose `base..head` is a large diff with the shapes that
/// cost the most: many files in several languages, scattered and dense edits, one
/// very long file, one very long line, and added, deleted and renamed files.
mod synthetic {
    use super::git;
    use std::fmt::Write;
    use std::path::Path;

    /// xorshift64*: the same numbers on every machine.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn chance(&mut self, pct: u64) -> bool {
            self.below(100) < pct
        }
    }

    const WORDS: &[&str] = &[
        "value", "count", "index", "buffer", "result", "config", "session", "parser", "token",
        "offset", "limit", "handler", "request", "response", "cache", "state",
    ];

    fn ident(r: &mut Rng) -> String {
        let a = WORDS[r.below(WORDS.len() as u64) as usize];
        let b = WORDS[r.below(WORDS.len() as u64) as usize];
        format!("{a}_{b}{}", r.below(100))
    }

    /// One plausible line of code in the language of `ext`.
    fn line(r: &mut Rng, ext: &str) -> String {
        let (a, b, c) = (ident(r), ident(r), ident(r));
        let n = r.below(10_000);
        let indent = "    ".repeat(1 + r.below(3) as usize);
        match (ext, r.below(4)) {
            ("rs", 0) => format!("{indent}let {a} = {b}.{c}({n});"),
            ("rs", 1) => {
                format!("{indent}if {a} > {n} {{ return Err(\"{b} overflowed\".into()); }}")
            }
            ("rs", 2) => format!("{indent}// {b} keeps {c} in step with {a}"),
            ("rs", _) => format!("{indent}self.{a}.insert({b}, {c}.clone());"),
            ("ts", 0) => format!("{indent}const {a} = await {b}.{c}({n});"),
            ("ts", 1) => format!("{indent}if ({a} > {n}) {{ throw new Error(`{b} overflowed`); }}"),
            ("ts", 2) => format!("{indent}// {b} keeps {c} in step with {a}"),
            ("ts", _) => format!("{indent}this.{a}.set({b}, {{ ...{c} }});"),
            ("py", 0) => format!("{indent}{a} = {b}.{c}({n})"),
            ("py", 1) => format!("{indent}if {a} > {n}: raise ValueError(f\"{b} overflowed\")"),
            ("py", 2) => format!("{indent}# {b} keeps {c} in step with {a}"),
            ("py", _) => format!("{indent}self.{a}[{b}] = dict({c})"),
            ("go", 0) => format!("{indent}{a} := {b}.{c}({n})"),
            ("go", 1) => {
                format!("{indent}if {a} > {n} {{ return fmt.Errorf(\"{b} overflowed\") }}")
            }
            ("go", 2) => format!("{indent}// {b} keeps {c} in step with {a}"),
            ("go", _) => format!("{indent}s.{a}[{b}] = {c}"),
            (_, 0) => format!("The {a} section explains how {b} relates to {c} ({n})."),
            (_, 1) => format!("- `{a}`: set {b} to {n}"),
            (_, 2) => String::new(),
            _ => format!("## {a} and {b}"),
        }
    }

    fn source(r: &mut Rng, ext: &str, lines: usize) -> Vec<String> {
        (0..lines).map(|_| line(r, ext)).collect()
    }

    /// `old` with edits: `dense` makes a change likely on any line, otherwise
    /// changes come in scattered runs.
    fn edit(r: &mut Rng, ext: &str, old: &[String], dense: bool) -> Vec<String> {
        let mut out = Vec::with_capacity(old.len() + old.len() / 8);
        let mut i = 0;
        while i < old.len() {
            let start = if dense { 30 } else { 4 };
            if !r.chance(start) {
                out.push(old[i].clone());
                i += 1;
                continue;
            }
            // A run of changes: modified, deleted and inserted lines.
            for _ in 0..1 + r.below(6) {
                if i >= old.len() {
                    break;
                }
                match r.below(10) {
                    0..=5 => {
                        out.push(line(r, ext));
                        i += 1;
                    }
                    6..=7 => i += 1,
                    _ => out.extend((0..1 + r.below(4)).map(|_| line(r, ext))),
                }
            }
        }
        out
    }

    fn write(dir: &Path, rel: &str, lines: &[String]) -> Result<(), String> {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
    }

    fn minified(r: &mut Rng, kb: usize) -> String {
        let mut s = String::with_capacity(kb * 1024);
        while s.len() < kb * 1024 {
            let _ = write!(
                s,
                "function {}(a,b){{return a+b*{};}}",
                ident(r),
                r.below(999)
            );
        }
        s
    }

    pub fn build(dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        git(dir, &["init", "-q"])?;
        git(dir, &["config", "core.autocrlf", "false"])?;
        let mut r = Rng(0x5eed_cafe_f00d_d00d);
        let exts = ["rs", "ts", "py", "go", "md"];

        // Base: the files the change edits, deletes and renames.
        let mut edited = Vec::new();
        for i in 0..140 {
            let ext = exts[i % exts.len()];
            let path = format!("src/mod{}/file{i}.{ext}", i % 12);
            let lines = 200 + r.below(700) as usize;
            let body = source(&mut r, ext, lines);
            write(dir, &path, &body)?;
            edited.push((path, ext, body));
        }
        let huge = source(&mut r, "rs", 30_000);
        write(dir, "src/huge.rs", &huge)?;
        write(dir, "assets/bundle.min.js", &[minified(&mut r, 300)])?;
        for i in 0..6 {
            write(dir, &format!("old/gone{i}.py"), &source(&mut r, "py", 400))?;
        }
        let moved: Vec<_> = (0..6).map(|_| source(&mut r, "go", 300)).collect();
        for (i, body) in moved.iter().enumerate() {
            write(dir, &format!("pkg/before{i}.go"), body)?;
        }
        git(dir, &["add", "-A"])?;
        git(dir, &["commit", "-qm", "base"])?;
        git(dir, &["tag", "base"])?;

        // Head: the change under review.
        for (n, (path, ext, body)) in edited.iter().enumerate() {
            let dense = n % 10 == 0;
            write(dir, path, &edit(&mut r, ext, body, dense))?;
        }
        write(dir, "src/huge.rs", &edit(&mut r, "rs", &huge, false))?;
        write(dir, "assets/bundle.min.js", &[minified(&mut r, 300)])?;
        for i in 0..6 {
            std::fs::remove_file(dir.join(format!("old/gone{i}.py"))).map_err(|e| e.to_string())?;
        }
        for (i, body) in moved.iter().enumerate() {
            std::fs::remove_file(dir.join(format!("pkg/before{i}.go")))
                .map_err(|e| e.to_string())?;
            let mut b = body.clone();
            b[10] = line(&mut r, "go");
            write(dir, &format!("pkg/after{i}.go"), &b)?;
        }
        for i in 0..12 {
            let ext = exts[i % exts.len()];
            write(
                dir,
                &format!("added/new{i}.{ext}"),
                &source(&mut r, ext, 500),
            )?;
        }
        git(dir, &["add", "-A"])?;
        git(dir, &["commit", "-qm", "head"])?;
        git(dir, &["tag", "head"])?;
        Ok(())
    }
}
