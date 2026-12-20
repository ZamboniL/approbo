// SPDX-License-Identifier: GPL-3.0-or-later
//! A review with no interface, driven by a script: what the integration tests in
//! `tests/review/` run instead of the window or the terminal.
//!
//! `APPROBO_SCRIPT=DIR` makes every review approbo would show (by hand, from the
//! hook, with `--watch`) run here instead. It writes what the review shows to
//! `DIR/shown.jsonl`, one JSON object per line: when it opens, after each reload,
//! and when it's submitted or closed. It takes its decisions from `DIR/commands`,
//! one JSON object per line, which the test appends to while the review is open.
//!
//! Commands, with `file` a path and `hunk` an index into what was last shown:
//!
//! - `{"do":"approve"|"reject"|"comment"|"ask","file":F,"hunk":N,"note":T}`
//! - `{"do":"approve_all"}`: every undecided hunk.
//! - `{"do":"general","note":T}`: the message to the agent.
//! - `{"do":"commit"}`: ask the agent to commit.
//! - `{"do":"reload"}`: read the diff again now (Ctrl+R).
//! - `{"do":"wait_reload","timeout_ms":N}`: wait until watch mode has gone `N`
//!   ms without reloading, then write a `timeout` state. Reloads meanwhile are
//!   written as usual and start the wait over.
//! - `{"do":"sync"}`: write a `synced` state, once every command before it is done.
//! - `{"do":"peek","symbol":S,"file":F,"tab":T,"select":N}`: the Peek popup (`d`),
//!   driven as the interfaces drive it, once its search is done. `file` is the file
//!   the symbol was picked in, whose extension ranks first. `tab` is `"references"`
//!   to ask for that list (the default is definitions), and `select` picks hit `N`
//!   of the list shown. Writes a `peek` state: the tab shown, the hits, and where
//!   `Enter` would go. With `"press_enter":true`, a hit in the diff is jumped to,
//!   and the state says where the review landed: the hunk selected, the line it
//!   asked to bring into view, and the identifier highlighted.
//! - `{"do":"quick_open","query":Q}`: what Quick-Open (`Ctrl+P`) lists for `Q`, best
//!   first. Writes a `quick_open` state. With `"press_enter":true`, the first match
//!   is gone to, and the state says where the review landed.
//! - `{"do":"open_editor","file":F,"hunk":N,"line":L}`: how Open in Editor (`o`)
//!   would launch the editor for hunk `N`, at line `L` of it (an index into its
//!   lines) when given. Writes an `editor` state; nothing is launched.
//! - `{"do":"split","file":F,"hunk":N}`: split a multi-change hunk into sub-hunks.
//! - `{"do":"approve_lines"|"reject_lines"|"clear_lines","file":F,"hunk":N,"first":A,"last":B,"note":T}`.
//! - `{"do":"suggest_edit","file":F,"hunk":N,"first":A,"last":B,"edited":S}`: attach a suggested edit.
//! - `{"do":"submit"}` or `{"do":"quit"}`.
//!
//! A review that gets no command for 30 seconds closes, so a broken test doesn't
//! hang.

use crate::diff::{Decision, FileDiff, Kind};
use crate::draft::Drafts;
use crate::review::{Effect, LineSel, Review};
use crate::ui::{Mode, Outcome};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The script's directory, when `APPROBO_SCRIPT` is set.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("APPROBO_SCRIPT")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

fn file_json(f: &FileDiff) -> Value {
    let hunks: Vec<Value> = f
        .hunks
        .iter()
        .map(|h| {
            let lines: Vec<String> = h
                .lines
                .iter()
                .map(|l| {
                    let mark = match l.kind {
                        Kind::Ctx => ' ',
                        Kind::Del => '-',
                        Kind::Add => '+',
                    };
                    format!("{mark}{}", l.text.trim_end_matches(['\n', '\r']))
                })
                .collect();
            let line_decisions: Vec<Value> = h
                .lines
                .iter()
                .enumerate()
                .filter_map(|(i, l)| l.decision.map(|d| json!({ "line": i, "decision": d })))
                .collect();
            let suggestions: Vec<String> = h
                .suggestions
                .iter()
                .map(|s| crate::diff::format_suggested_diff(h, s))
                .filter(|d| !d.is_empty())
                .collect();
            json!({
                "header": h.header,
                "decision": h.decision,
                "note": h.note,
                "lines": lines,
                "can_split": crate::diff::can_split_hunk(h),
                "line_decisions": line_decisions,
                "suggestions": suggestions,
            })
        })
        .collect();
    json!({
        "path": f.path,
        "old_path": f.old_path,
        "status": f.status.letter(),
        "binary": f.binary,
        "old": String::from_utf8_lossy(&f.old_bytes),
        "new": f.new_exists.then(|| String::from_utf8_lossy(&f.new_bytes)),
        "hunks": hunks,
    })
}

/// The agent's notes as the review placed them: its summary, the tour step
/// titles, and each note as `[path, summary]`.
fn notes_json(r: &Review) -> Value {
    let on: Vec<Value> = r
        .notes
        .by_file
        .iter()
        .enumerate()
        .flat_map(|(fi, list)| {
            let path = r.files.get(fi).map(|f| f.path.as_str()).unwrap_or_default();
            list.iter().map(move |(_, n)| json!([path, n.summary]))
        })
        .collect();
    json!({
        "summary": r.notes.summary,
        "tour": r.notes.tour.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
        "on": on,
        "others": r
            .notes
            .others
            .iter()
            .map(|(path, n)| json!([path, n.summary]))
            .collect::<Vec<_>>(),
    })
}

/// What the last review asked for, as this one shows it: each item's text, the
/// agent's reply, where it landed (`[path, hunk]`, the hunk `null` for the whole
/// file; `null` when it's on no file of this review), and whether it's listed as
/// not addressed.
fn prior_json(r: &Review) -> Vec<Value> {
    let on = |i: usize| {
        r.linked.by_file.iter().enumerate().find_map(|(fi, v)| {
            let (h, _) = v.iter().find(|(_, j)| *j == i)?;
            Some(json!([r.files.get(fi)?.path, h]))
        })
    };
    r.prior
        .iter()
        .enumerate()
        .map(|(i, a)| {
            json!({
                "id": a.tag(),
                "text": a.text(),
                "reply": a.reply().map(|(label, text)| format!("{label}: {text}")),
                "on": on(i),
                "unaddressed": r.linked.unaddressed.contains(&i),
            })
        })
        .collect()
}

struct Run {
    dir: PathBuf,
    seq: usize,
    read: usize,
}

impl Run {
    fn emit(&mut self, event: &str, r: &Review, extra: Value) {
        self.seq += 1;
        let mut v = json!({
            "seq": self.seq,
            "event": event,
            "source": r.source.describe(),
            "session": r.session,
            "agent_message": r.agent_message,
            "files": r.files.iter().map(file_json).collect::<Vec<_>>(),
            "notes": notes_json(r),
            "prior": prior_json(r),
        });
        if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
            m.extend(e);
        }
        let line = v.to_string() + "\n";
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("shown.jsonl"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// The commands appended since the last look.
    fn commands(&mut self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join("commands")).unwrap_or_default();
        // Only whole lines: the test may be in the middle of writing one.
        let Some(end) = text.rfind('\n') else {
            return Vec::new();
        };
        let new = text.get(self.read..=end).unwrap_or_default();
        self.read = end + 1;
        new.lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

fn find_hunk(r: &Review, c: &Value) -> Result<(usize, usize), String> {
    let path = c["file"].as_str().unwrap_or_default();
    let n = c["hunk"].as_u64().unwrap_or(0) as usize;
    let fi = r
        .files
        .iter()
        .position(|f| f.path == path)
        .ok_or_else(|| format!("no file {path} in the review"))?;
    if n >= r.files[fi].hunks.len() {
        return Err(format!("{path} has no hunk {n}"));
    }
    Ok((fi, n))
}

fn hunk_mut<'a>(r: &'a mut Review, c: &Value) -> Result<&'a mut crate::diff::Hunk, String> {
    let path = c["file"].as_str().unwrap_or_default();
    let n = c["hunk"].as_u64().unwrap_or(0) as usize;
    r.files
        .iter_mut()
        .find(|f| f.path == path)
        .ok_or_else(|| format!("no file {path} in the review"))?
        .hunks
        .get_mut(n)
        .ok_or_else(|| format!("{path} has no hunk {n}"))
}

/// Run `review` from the script in `dir` until it's submitted or closed.
pub fn run(
    repo: PathBuf,
    mut review: Review,
    _mode: Mode,
    dir: PathBuf,
) -> Result<Option<Outcome>, String> {
    let (mut drafts, _) = Drafts::open(&repo, &mut review);
    let mut run = Run {
        dir,
        seq: 0,
        read: 0,
    };
    run.emit("open", &review, json!({}));
    let mut idle = Instant::now();
    let mut waiting: Option<(Instant, Duration)> = None;
    let mut queue: std::collections::VecDeque<Value> = Default::default();
    let mut poll_ms = 1u64;
    loop {
        // Watch mode reloads on its own, as the interfaces do every frame.
        match reload(&repo, &mut review, &mut drafts, false) {
            Ok(Some(msg)) => {
                run.emit("reload", &review, json!({ "message": msg }));
                if let Some((until, quiet)) = waiting.as_mut() {
                    *until = Instant::now() + *quiet;
                }
                poll_ms = 1;
            }
            Ok(None) => {}
            Err(e) => run.emit("error", &review, json!({ "error": e })),
        }
        if let Some((until, _)) = waiting {
            if Instant::now() > until {
                run.emit("timeout", &review, json!({}));
                waiting = None;
                poll_ms = 1;
            } else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
        }
        queue.extend(run.commands());
        let Some(c) = queue.pop_front() else {
            if idle.elapsed() > Duration::from_secs(30) {
                run.emit("closed", &review, json!({ "reason": "no command for 30s" }));
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(poll_ms));
            poll_ms = (poll_ms * 2).min(5);
            continue;
        };
        idle = Instant::now();
        poll_ms = 1;
        let action = c["do"].as_str().unwrap_or_default();
        let note = c["note"].as_str().unwrap_or_default().to_owned();
        let decision = match action {
            "approve" => Some(Decision::Approve),
            "reject" => Some(Decision::Reject),
            "comment" => Some(Decision::Comment),
            "ask" => Some(Decision::Ask),
            _ => None,
        };
        if let Some(d) = decision {
            match hunk_mut(&mut review, &c) {
                Ok(h) => {
                    h.decision = d;
                    h.note = note;
                }
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            }
            drafts.save(&review);
            continue;
        }
        match action {
            "approve_all" => review.approve_all_pending(),
            "split" => match find_hunk(&review, &c) {
                Ok((fi, hi)) => {
                    review.select_hunk(fi, hi);
                    if review.split_hunk().is_none() {
                        run.emit(
                            "error",
                            &review,
                            json!({ "error": format!("cannot split hunk {hi} of {}", review.files[fi].path) }),
                        );
                    }
                }
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "approve_lines" | "reject_lines" | "clear_lines" => match find_hunk(&review, &c) {
                Ok((fi, hi)) => {
                    let first = c["first"].as_u64().unwrap_or(0) as usize;
                    let last = c["last"].as_u64().unwrap_or(first as u64) as usize;
                    let max_li = review.files[fi].hunks[hi].lines.len().saturating_sub(1);
                    review.select_hunk(fi, hi);
                    review.lines = Some(LineSel {
                        fi,
                        hi,
                        anchor: first.min(max_li),
                        cursor: last.min(max_li),
                        right: true,
                    });
                    if action == "clear_lines" {
                        review.clear();
                    } else {
                        let d = if action == "approve_lines" {
                            Decision::Approve
                        } else {
                            Decision::Reject
                        };
                        if let Effect::LineNote(nfi, nhi, ci) = review.set_decision(d) {
                            review.files[nfi].hunks[nhi].comments[ci].text = note;
                            review.drop_if_empty(nfi, nhi, ci);
                        }
                    }
                }
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "suggest_edit" => match find_hunk(&review, &c) {
                Ok((fi, hi)) => {
                    review.select_hunk(fi, hi);
                    if let (Some(a), b_opt) = (c["first"].as_u64(), c["last"].as_u64()) {
                        let max_li = review.files[fi].hunks[hi].lines.len().saturating_sub(1);
                        let first = (a as usize).min(max_li);
                        let last = b_opt.unwrap_or(a) as usize;
                        review.lines = Some(LineSel {
                            fi,
                            hi,
                            anchor: first,
                            cursor: last.min(max_li),
                            right: true,
                        });
                    }
                    let edited = c["edited"].as_str().unwrap_or_default().to_owned();
                    if let Some(target) = review.prepare_suggest_edit() {
                        review.apply_suggest_edit(&target, edited);
                    }
                }
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "general" => review.general = note,
            "commit" => review.commit = Some(true),
            "reload" => match reload(&repo, &mut review, &mut drafts, true) {
                Ok(msg) => run.emit("reload", &review, json!({ "message": msg })),
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "wait_reload" => {
                let quiet = Duration::from_millis(c["timeout_ms"].as_u64().unwrap_or(10_000));
                waiting = Some((Instant::now() + quiet, quiet));
            }
            "sync" => run.emit("synced", &review, json!({})),
            "peek" => match peek(&repo, &mut review, &c) {
                Ok(v) => run.emit("peek", &review, json!({ "peek": v })),
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "quick_open" => {
                let v = quick_open(&mut review, &c);
                run.emit("quick_open", &review, v);
            }
            "open_editor" => match open_editor(&repo, &mut review, &c) {
                Ok(v) => run.emit("editor", &review, json!({ "editor": v })),
                Err(e) => run.emit("error", &review, json!({ "error": e })),
            },
            "submit" => {
                let s = review.submit(&repo)?;
                drafts.discard();
                run.emit("submitted", &review, json!({ "message": s.message }));
                return Ok(Some(Outcome::from(s)));
            }
            "quit" => {
                drafts.save(&review);
                run.emit("closed", &review, json!({ "reason": "quit" }));
                return Ok(None);
            }
            other => run.emit(
                "error",
                &review,
                json!({ "error": format!("unknown command {other:?}") }),
            ),
        }
        drafts.save(&review);
    }
}

/// Where a diff location points, as a test names it: the file's path, the hunk, and
/// the line within it.
fn diff_loc_json(r: &Review, loc: Option<(usize, usize, Option<usize>)>) -> Value {
    match loc {
        Some((fi, hi, li)) => json!({ "file": r.files[fi].path, "hunk": hi, "line": li }),
        None => Value::Null,
    }
}

fn peek(repo: &Path, r: &mut Review, c: &Value) -> Result<Value, String> {
    use crate::nav::{Peek, PeekGo, PeekTab};
    // Peek ranks hits by the selected file's extension: select the file it was asked from.
    if let Some(fi) = c["file"]
        .as_str()
        .and_then(|p| r.files.iter().position(|f| f.path == p))
        && !r.files[fi].hunks.is_empty()
    {
        r.select_hunk(fi, 0);
    }
    let tab = match c["tab"].as_str() {
        Some("references") => PeekTab::References,
        _ => PeekTab::Definitions,
    };
    let symbol = c["symbol"].as_str().unwrap_or_default().to_owned();
    let mut p = Peek::search(repo, r, symbol, tab);
    let until = Instant::now() + Duration::from_secs(20);
    while matches!(p, Peek::Searching { .. }) {
        p.poll(&r.files)?;
        if Instant::now() > until {
            return Err("symbol search took over 20s".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    if let Some(i) = c["select"].as_u64() {
        p.select(i as usize);
    }
    let go = match p.go(false) {
        Some(PeekGo::Jump { fi, hi, li }) => {
            json!({ "jump": diff_loc_json(r, Some((fi, hi, li))) })
        }
        Some(PeekGo::Editor { path, line }) => json!({ "editor": { "path": path, "line": line } }),
        None => Value::Null,
    };
    let res = p.result().ok_or("the search showed no result")?;
    let hits = |hits: &[crate::nav::PeekHit]| -> Vec<Value> {
        hits.iter()
            .map(|h| {
                json!({
                    "path": h.path,
                    "line": h.line,
                    "text": h.text,
                    "in_diff": diff_loc_json(r, h.diff_loc),
                })
            })
            .collect()
    };
    let mut out = json!({
        "symbol": p.symbol(),
        "tab": match p.tab() {
            PeekTab::Definitions => "definitions",
            PeekTab::References => "references",
        },
        "defs": hits(&res.defs),
        "refs": hits(&res.refs),
        "truncated": res.truncated,
        "selected": p.selected(),
        "enter": go,
    });
    // Press Enter, as the interfaces do, and say where the selection landed.
    if c["press_enter"].as_bool() == Some(true)
        && let Some(PeekGo::Jump { .. }) = p.enter(r, false)
    {
        out["landed"] = landed(r);
    }
    Ok(out)
}

/// Where a jump left the review: the selected hunk, the line asked to be brought
/// into view, and the highlighted identifier.
fn landed(r: &Review) -> Value {
    json!({
        "hunk": diff_loc_json(r, r.sel_pair().map(|(fi, hi)| (fi, hi, None))),
        "line": diff_loc_json(r, r.jump_line.map(|(fi, hi, li)| (fi, hi, Some(li)))),
        "highlight": r.highlight.as_ref().map(|(fi, s)| json!({ "file": r.files[*fi].path, "ident": s })),
    })
}

fn quick_open(r: &mut Review, c: &Value) -> Value {
    let items = crate::nav::collect_quick_items(&r.files);
    let matches = crate::nav::filter_quick_items(&items, c["query"].as_str().unwrap_or_default());
    let listed: Vec<Value> = matches
        .iter()
        .map(|(item, _)| match item {
            crate::nav::QuickItem::File { path, .. } => json!({ "file": path }),
            crate::nav::QuickItem::Symbol {
                fi,
                hi,
                li,
                name,
                kind,
                ..
            } => json!({
                "symbol": name,
                "kind": kind,
                "at": diff_loc_json(r, Some((*fi, *hi, *li))),
            }),
        })
        .collect();
    let mut out = json!({ "quick_open": listed });
    // Press Enter on the first match, as the interfaces do.
    if c["press_enter"].as_bool() == Some(true)
        && let Some((item, _)) = matches.first()
    {
        let item = (*item).clone();
        item.go(r);
        out["landed"] = landed(r);
    }
    out
}

fn open_editor(repo: &Path, r: &mut Review, c: &Value) -> Result<Value, String> {
    let path = c["file"].as_str().unwrap_or_default();
    let fi = r
        .files
        .iter()
        .position(|f| f.path == path)
        .ok_or_else(|| format!("no file {path} in the review"))?;
    let hi = c["hunk"].as_u64().unwrap_or(0) as usize;
    if hi >= r.files[fi].hunks.len() {
        return Err(format!("{path} has no hunk {hi}"));
    }
    r.select_hunk(fi, hi);
    r.lines = c["line"].as_u64().map(|li| crate::review::LineSel {
        fi,
        hi,
        anchor: li as usize,
        cursor: li as usize,
        right: true,
    });
    let target = crate::nav::current_editor_target(repo, r);
    r.lines = None;
    let target = target?;
    let cfg = crate::ui::ui_config();
    let spec = crate::nav::resolve_editor_spec(cfg.editor.as_deref())
        .ok_or("no editor: set [ui] editor or $EDITOR")?;
    let plan = crate::nav::build_editor_plan(&spec, &target).ok_or("empty editor command")?;
    Ok(json!({
        "program": plan.program,
        "args": plan.args,
        "terminal": plan.is_terminal,
        "line": target.line,
    }))
}

fn reload(
    repo: &Path,
    r: &mut Review,
    drafts: &mut Drafts,
    now: bool,
) -> Result<Option<Option<String>>, String> {
    Ok(crate::ui::reload(repo, r, drafts, now)?.map(|(_, msg)| msg))
}

fn inbox_json(inbox: &crate::inbox::Inbox) -> Value {
    let items: Vec<Value> = inbox
        .items
        .iter()
        .map(|i| {
            json!({
                "id": i.id,
                "repo": i.repo_name,
                "agent": i.agent,
                "summary": i.summary,
                "files": i.files,
                "pending_hunks": i.pending_hunks,
                "high_flags": i.high_flags,
                "waiting_hook": i.waiting_hook,
            })
        })
        .collect();
    json!({
        "active": inbox.active_id,
        "items": items,
    })
}

/// Scripted runner for `approbo inbox`, used by integration tests.
pub fn run_inbox(
    mut inbox: crate::inbox::Inbox,
    cfg: &crate::ui::UiConfig,
    dir: PathBuf,
) -> Result<(), String> {
    let (mut repo, mut review, mut mode) = match inbox.first_id() {
        Some(id) => inbox
            .load_session(&id, cfg)
            .unwrap_or_else(|_| crate::inbox::Inbox::empty_review(cfg)),
        None => crate::inbox::Inbox::empty_review(cfg),
    };
    let (mut drafts, _) = Drafts::open(&repo, &mut review);
    let mut run = Run {
        dir,
        seq: 0,
        read: 0,
    };
    run.emit("open", &review, json!({ "inbox": inbox_json(&inbox) }));
    let mut idle = Instant::now();
    let mut waiting_inbox: Option<(Instant, usize, bool)> = None;
    let mut queue: std::collections::VecDeque<Value> = Default::default();
    let mut poll_ms = 1u64;

    loop {
        if inbox.poll() {
            if inbox.active_id.is_none()
                && let Some(next_id) = inbox.first_id()
                && let Ok((r_repo, r_rev, r_mode)) = inbox.load_session(&next_id, cfg)
            {
                repo = r_repo;
                review = r_rev;
                mode = r_mode;
                drafts = Drafts::open(&repo, &mut review).0;
            }
            if let Some((_, want, require_live)) = waiting_inbox {
                let count = if require_live {
                    inbox.items.iter().filter(|i| i.waiting_hook).count()
                } else {
                    inbox.items.len()
                };
                if count >= want {
                    run.emit(
                        "inbox_update",
                        &review,
                        json!({ "inbox": inbox_json(&inbox) }),
                    );
                    waiting_inbox = None;
                    poll_ms = 1;
                }
            }
        }
        if let Some((until, _, _)) = waiting_inbox {
            if Instant::now() > until {
                run.emit("timeout", &review, json!({ "inbox": inbox_json(&inbox) }));
                waiting_inbox = None;
                poll_ms = 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
        }
        queue.extend(run.commands());
        let Some(c) = queue.pop_front() else {
            if idle.elapsed() > Duration::from_secs(30) {
                run.emit("closed", &review, json!({ "reason": "no command for 30s" }));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(poll_ms));
            poll_ms = (poll_ms * 2).min(5);
            continue;
        };
        idle = Instant::now();
        poll_ms = 1;
        let action = c["do"].as_str().unwrap_or_default();
        let note = c["note"].as_str().unwrap_or_default().to_owned();
        match action {
            "approve" | "reject" | "comment" | "ask" => {
                let d = match action {
                    "approve" => Decision::Approve,
                    "reject" => Decision::Reject,
                    "comment" => Decision::Comment,
                    _ => Decision::Ask,
                };
                match hunk_mut(&mut review, &c) {
                    Ok(h) => {
                        h.decision = d;
                        h.note = note;
                    }
                    Err(e) => run.emit("error", &review, json!({ "error": e })),
                }
            }
            "approve_all" => review.approve_all_pending(),
            "switch" => {
                let id = c["id"].as_str().unwrap_or_default();
                drafts.save(&review);
                match inbox.load_session(id, cfg) {
                    Ok((r_repo, r_rev, r_mode)) => {
                        repo = r_repo;
                        review = r_rev;
                        mode = r_mode;
                        drafts = Drafts::open(&repo, &mut review).0;
                        run.emit("switched", &review, json!({ "inbox": inbox_json(&inbox) }));
                    }
                    Err(e) => run.emit("error", &review, json!({ "error": e })),
                }
            }
            "wait_inbox" => {
                let ms = c["timeout_ms"].as_u64().unwrap_or(10_000);
                let want = c["min_items"].as_u64().unwrap_or(1) as usize;
                let require_live = c["waiting_hook"].as_bool().unwrap_or(false);
                inbox.refresh();
                let count = if require_live {
                    inbox.items.iter().filter(|i| i.waiting_hook).count()
                } else {
                    inbox.items.len()
                };
                if count >= want {
                    if inbox.active_id.is_none()
                        && let Some(next_id) = inbox.first_id()
                        && let Ok((r_repo, r_rev, r_mode)) = inbox.load_session(&next_id, cfg)
                    {
                        repo = r_repo;
                        review = r_rev;
                        mode = r_mode;
                        drafts = Drafts::open(&repo, &mut review).0;
                    }
                    run.emit(
                        "inbox_update",
                        &review,
                        json!({ "inbox": inbox_json(&inbox) }),
                    );
                } else {
                    waiting_inbox = Some((
                        Instant::now() + Duration::from_millis(ms),
                        want,
                        require_live,
                    ));
                }
            }
            "sync" => run.emit("synced", &review, json!({ "inbox": inbox_json(&inbox) })),
            "submit" => {
                let s = review.submit(&repo)?;
                drafts.discard();
                let (notice, next) = inbox.complete_submit(&s, mode, cfg);
                if let Some(next_id) = &next
                    && let Ok((r_repo, r_rev, r_mode)) = inbox.load_session(next_id, cfg)
                {
                    repo = r_repo;
                    review = r_rev;
                    mode = r_mode;
                    drafts = Drafts::open(&repo, &mut review).0;
                } else {
                    let (r_repo, r_rev, r_mode) = crate::inbox::Inbox::empty_review(cfg);
                    repo = r_repo;
                    review = r_rev;
                    mode = r_mode;
                    drafts = Drafts::off();
                }
                run.emit(
                    "submitted",
                    &review,
                    json!({
                        "message": s.message,
                        "notice": notice,
                        "next": next,
                        "inbox": inbox_json(&inbox),
                    }),
                );
            }
            "quit" => {
                drafts.save(&review);
                run.emit("closed", &review, json!({ "reason": "quit" }));
                return Ok(());
            }
            other => run.emit(
                "error",
                &review,
                json!({ "error": format!("unknown command {other:?}") }),
            ),
        }
        drafts.save(&review);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Source;

    #[test]
    fn open_editor_clears_lines_when_target_fails() {
        let dir = tempfile::tempdir().unwrap();
        // Deleted file has no on-disk file, so current_editor_target fails.
        let file = crate::diff::build_file(crate::diff::Versions {
            path: "deleted.rs".into(),
            old_path: None,
            status: crate::git::Status::Deleted,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"gone\n".to_vec(),
            new: None,
        })
        .unwrap();
        let mut r = Review::new(vec![file], false, Source::Worktree);
        let cmd = json!({ "file": "deleted.rs", "hunk": 0, "line": 0 });
        assert!(open_editor(dir.path(), &mut r, &cmd).is_err());
        assert!(
            r.lines.is_none(),
            "failed open_editor must not leak r.lines"
        );
    }
}
