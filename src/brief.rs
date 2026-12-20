// SPDX-License-Identifier: GPL-3.0-or-later
//! The turn at a glance, for both interfaces: what was asked, whether the agent
//! checked its work, the reviewer's own checks, earlier feedback it didn't
//! address, and what it said. Built as plain sections so the window and the
//! terminal show the same thing.

use crate::checks::State;
use crate::review::Review;
use crate::turn::{CmdKind, TurnInfo, Verify};
use std::collections::{HashMap, HashSet};

/// How a line should look.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Text,
    Dim,
    Good,
    Warn,
    Bad,
}

/// Where a line leads in the review.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// A file, by index.
    File(usize),
    /// A hunk, as (file, hunk).
    Hunk(usize, usize),
}

/// One line of a section.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub tone: Tone,
    pub text: String,
    /// Said quietly after the text: where it is, who did it, how long it took.
    pub meta: Option<String>,
    /// Where a click on it goes, in the window.
    pub target: Option<Target>,
    /// What there is to read under it: a command's output.
    pub detail: Option<String>,
    /// Show `detail` without being asked: a failure.
    pub open: bool,
    /// Background a reader can skip: the window hides it until asked.
    pub minor: bool,
}

impl Line {
    pub fn new(tone: Tone, text: impl Into<String>) -> Line {
        Line {
            tone,
            text: text.into(),
            meta: None,
            target: None,
            detail: None,
            open: false,
            minor: false,
        }
    }

    fn minor(mut self, m: bool) -> Line {
        self.minor = m;
        self
    }

    fn meta(mut self, m: impl Into<String>) -> Line {
        let m = m.into();
        self.meta = (!m.is_empty()).then_some(m);
        self
    }

    fn to(mut self, t: Option<Target>) -> Line {
        self.target = t;
        self
    }

    fn detail(mut self, d: &str, open: bool) -> Line {
        if !d.trim().is_empty() {
            self.detail = Some(d.trim_end().to_owned());
            self.open = open;
        }
        self
    }
}

/// One section of the turn panel: a title, some prose and its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: &'static str,
    /// Prose written by a person or the agent, as Markdown, shown before `lines`.
    pub text: Option<String>,
    pub lines: Vec<Line>,
    /// A side column's worth: shown beside the rest when there's room.
    pub aside: bool,
}

impl Section {
    fn new(title: &'static str) -> Section {
        Section {
            title,
            text: None,
            lines: Vec::new(),
            aside: false,
        }
    }
}

/// The status in one short phrase, for the top bar: the most important warning,
/// else the best news. `None` when nothing's known.
pub fn headline(r: &Review) -> Option<(Tone, String)> {
    let failed = r.checks.failed().count();
    if failed > 0 {
        return Some((Tone::Bad, format!("{failed} check(s) failed")));
    }
    let verify = r.turn.as_ref().map(|t| t.verify());
    match &verify {
        Some(v @ Verify::Failing(_)) => return Some((Tone::Bad, v.short())),
        Some(v @ (Verify::Stale(_) | Verify::Nothing)) => return Some((Tone::Warn, v.short())),
        _ => {}
    }
    if r.checks.running() {
        return Some((Tone::Dim, "checks running…".into()));
    }
    if !r.checks.list.is_empty() {
        return Some((Tone::Good, "checks passed".into()));
    }
    match verify {
        Some(v @ Verify::Passed { tests: true, .. }) => Some((Tone::Good, v.short())),
        Some(v @ Verify::Passed { .. }) => Some((Tone::Warn, v.short())),
        _ => None,
    }
}

/// The turn's state as a few short phrases, worst first, for the top of the Turn
/// tab: whether the checks back up the diff, what wasn't addressed, how far the
/// review is.
pub fn glance(r: &Review) -> Vec<(Tone, String)> {
    let mut out = Vec::new();
    let failed = r.checks.failed().count();
    if failed > 0 {
        out.push((Tone::Bad, format!("{failed} of your checks failed")));
    }
    if let Some(t) = &r.turn {
        let v = t.verify();
        match &v {
            Verify::Failing(_) => out.push((Tone::Bad, v.short())),
            Verify::Stale(c) => {
                let n = unchecked_in_review(r, t).len();
                out.push((
                    Tone::Warn,
                    if n > 0 {
                        format!("{n} file(s) edited after the last {}", c.kind.label())
                    } else {
                        v.short()
                    },
                ));
            }
            Verify::Nothing => out.push((Tone::Warn, v.short())),
            Verify::Passed { tests: true, .. } => out.push((Tone::Good, v.short())),
            Verify::Passed { .. } => out.push((Tone::Warn, v.short())),
            Verify::NoEdits => {}
        }
    }
    if r.checks.running() {
        out.push((Tone::Dim, "your checks are running…".into()));
    } else if !r.checks.list.is_empty() && failed == 0 {
        out.push((Tone::Good, "your checks passed".into()));
    }
    let n = r.linked.unaddressed.len();
    if n > 0 {
        out.push((
            Tone::Warn,
            format!("{n} not addressed since your last review"),
        ));
    }
    let c = r.counts();
    if c.total > 0 {
        let tone = if c.pending == 0 {
            Tone::Good
        } else {
            Tone::Dim
        };
        out.push((
            tone,
            format!("{}/{} hunks decided", c.total - c.pending, c.total),
        ));
    }
    out
}

/// The prompt on one line, cut to `max` characters.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn prompt_line(r: &Review, max: usize) -> Option<String> {
    let p = r.turn.as_ref()?.prompt.as_deref()?;
    let one = p.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if one.chars().count() > max {
        one.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    } else {
        one
    })
}

/// The checks the timeline shows without being asked: the last ones run.
const CHECKS_SHOWN: usize = 3;

/// Characters of a command shown in the timeline; opening it shows all of it.
const CMD_SHOWN: usize = 72;

/// Routine commands in a row from which they're one step of the timeline.
const ROUTINE_RUN: usize = 3;

/// Notes listed by name in "What the agent says it did"; the rest are counted.
const NOTES_LISTED: usize = 30;

/// Whether [`sections`] would return at least one section, without allocating.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn has_sections(r: &Review) -> bool {
    r.turn.is_some()
        || !r.notes.tour.is_empty()
        || has_agent_notes(r)
        || !r.notes.others.is_empty()
        || !r.linked.unaddressed.is_empty()
        || !r.linked.replied.is_empty()
        || r.prior
            .iter()
            .any(|a| a.kind == crate::followup::AskKind::General)
        || !r.checks.list.is_empty()
        || r.agent_message.is_some()
}

fn has_agent_notes(r: &Review) -> bool {
    if !r.notes.summary.trim().is_empty() {
        return true;
    }
    if r.notes.total() == 0 {
        return false;
    }
    (0..r.files.len()).any(|fi| {
        r.notes.summary_of(fi).is_some() || r.notes.by_file.get(fi).is_some_and(|n| !n.is_empty())
    })
}

/// Every section that has something in it, in reading order.
pub fn sections(r: &Review) -> Vec<Section> {
    let mut out = Vec::new();
    if let Some(p) = r.turn.as_ref().and_then(|t| t.prompt.as_deref()) {
        let mut s = Section::new("What you asked");
        s.text = Some(p.to_owned());
        out.push(s);
    }
    if let Some(s) = guided_tour(r) {
        out.push(s);
    }
    if let Some(s) = agent_notes(r) {
        out.push(s);
    }
    if let Some(s) = other_notes(r) {
        out.push(s);
    }
    if let Some(s) = last_review(r) {
        out.push(s);
    }
    let files_at = out.len();
    if let Some(t) = &r.turn {
        out.push(timeline(r, t));
    }
    if let Some(s) = own_checks(r) {
        out.push(s);
    }
    if let Some(t) = r.turn.as_ref().filter(|t| !t.subagents.is_empty()) {
        let mut s = Section::new("Sub-agents");
        s.aside = true;
        s.lines = t
            .subagents
            .iter()
            .map(|a| Line::new(Tone::Text, a.clone()))
            .collect();
        out.push(s);
    }
    if let Some(m) = &r.agent_message {
        let mut s = Section::new("What the agent said");
        s.text = Some(m.clone());
        out.push(s);
    }
    // The files only mean something next to what the turn says about them.
    if !out.is_empty() && !r.files.is_empty() {
        out.insert(files_at, files(r));
    }
    out
}

fn guided_tour(r: &Review) -> Option<Section> {
    if r.notes.tour.is_empty() {
        return None;
    }
    let mut s = Section::new("Guided tour");
    for step in &r.notes.tour {
        let mut line = Line::new(Tone::Text, format!("{}. {}", step.number, step.title));
        if let Some(f) = r.files.get(step.file) {
            line.meta = Some(match step.hunk {
                Some(hi) => format!("{} (hunk {})", f.path, hi + 1),
                None => f.path.clone(),
            });
        }
        line.target = Some(match step.hunk {
            Some(hi) => Target::Hunk(step.file, hi),
            None => Target::File(step.file),
        });
        if !step.description.is_empty() {
            line.detail = Some(step.description.clone());
            line.open = true;
        }
        s.lines.push(line);
    }
    Some(s)
}

fn agent_notes(r: &Review) -> Option<Section> {
    if r.notes.summary.trim().is_empty() && r.notes.total() == 0 {
        return None;
    }
    let mut items: Vec<(usize, Option<usize>, &str)> = Vec::new();
    for fi in 0..r.files.len() {
        if let Some(summary) = r.notes.summary_of(fi) {
            items.push((fi, None, summary));
        }
        if let Some(notes) = r.notes.by_file.get(fi) {
            for (h, n) in notes {
                items.push((fi, *h, n.summary.as_str()));
            }
        }
    }
    let total = items.len();
    if r.notes.summary.trim().is_empty() && total == 0 {
        return None;
    }
    let mut s = Section::new("What the agent says it did");
    if !r.notes.summary.trim().is_empty() {
        s.text = Some(r.notes.summary.clone());
    }
    for &(fi, h, summary) in items.iter().take(NOTES_LISTED) {
        let target = match h {
            Some(h) => Target::Hunk(fi, h),
            None => Target::File(fi),
        };
        s.lines.push(
            Line::new(Tone::Text, summary.to_owned())
                .meta(r.files[fi].path.clone())
                .to(Some(target)),
        );
    }
    if total > NOTES_LISTED {
        s.lines.push(Line::new(
            Tone::Dim,
            format!(
                "…and {} more: {{ and }} jump between them in the review",
                total - NOTES_LISTED
            ),
        ));
    }
    Some(s)
}

/// Notes the agent wrote about files that aren't in this review, often ones you
/// already approved: there's no hunk to show them on, so they're listed here.
fn other_notes(r: &Review) -> Option<Section> {
    let others = &r.notes.others;
    if others.is_empty() {
        return None;
    }
    let mut s = Section::new("Notes on files not in this review");
    for (path, n) in others.iter().take(NOTES_LISTED) {
        let place = n.place();
        let meta = if place.is_empty() {
            path.clone()
        } else {
            format!("{path}, {place}")
        };
        let mut line = Line::new(Tone::Text, n.summary.clone()).meta(meta);
        if !n.rationale.is_empty() {
            line.detail = Some(n.rationale.clone());
            line.open = true;
        }
        s.lines.push(line);
    }
    if others.len() > NOTES_LISTED {
        s.lines.push(Line::new(
            Tone::Dim,
            format!(
                "…and {} more (approbo notes lists them)",
                others.len() - NOTES_LISTED
            ),
        ));
    }
    Some(s)
}

fn last_review(r: &Review) -> Option<Section> {
    let general: Vec<_> = r
        .prior
        .iter()
        .filter(|a| a.kind == crate::followup::AskKind::General)
        .collect();
    if r.linked.unaddressed.is_empty() && r.linked.replied.is_empty() && general.is_empty() {
        return None;
    }
    let mut s = Section::new("Your last review");
    for &i in &r.linked.unaddressed {
        let a = &r.prior[i];
        s.lines.push(
            Line::new(Tone::Warn, a.text())
                .meta(a.path.clone())
                .to(prior_target(r, i)),
        );
        if let Some(res) = a.resolution.as_ref().filter(|_| a.says_fixed()) {
            s.lines.push(Line::new(
                Tone::Warn,
                format!(
                    "↳ The agent says it fixed this, but didn't change the file again: {}",
                    res.text
                ),
            ));
        }
    }
    if !r.linked.unaddressed.is_empty() {
        s.lines.push(Line::new(
            Tone::Dim,
            "The agent didn't change these files again since your last review.",
        ));
    }
    for &i in &r.linked.replied {
        let a = &r.prior[i];
        s.lines.push(
            Line::new(Tone::Text, a.text())
                .meta(a.path.clone())
                .to(prior_target(r, i)),
        );
        push_reply(&mut s, a);
    }
    for a in general {
        s.lines.push(Line::new(Tone::Text, a.text()));
        push_reply(&mut s, a);
    }
    Some(s)
}

/// The agent's reply to `a`, under it.
fn push_reply(s: &mut Section, a: &crate::followup::Asked) {
    if let Some((label, text)) = a.reply() {
        s.lines
            .push(Line::new(Tone::Text, format!("↳ {label}: {text}")));
    }
}

/// Where item `i` of the last review lands in this one.
fn prior_target(r: &Review, i: usize) -> Option<Target> {
    for (fi, v) in r.linked.by_file.iter().enumerate() {
        if let Some((h, _)) = v.iter().find(|(_, j)| *j == i) {
            return Some(match h {
                Some(h) => Target::Hunk(fi, *h),
                None => Target::File(fi),
            });
        }
    }
    let path = &r.prior[i].path;
    r.files
        .iter()
        .position(|f| &f.path == path)
        .map(Target::File)
}

/// The files of the review that the agent edited after its last passing check.
fn unchecked_in_review<'a>(r: &Review, t: &'a TurnInfo) -> Vec<&'a str> {
    let in_review: HashSet<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
    t.unchecked()
        .into_iter()
        .filter(|p| in_review.contains(p))
        .collect()
}

fn files(r: &Review) -> Section {
    let unchecked: HashSet<&str> = r
        .turn
        .as_ref()
        .filter(|t| !t.edits.is_empty())
        .map(|t| t.unchecked().into_iter().collect())
        .unwrap_or_default();
    let mut s = Section::new("Files");
    s.aside = true;
    for (fi, f) in r.files.iter().enumerate() {
        let one = std::slice::from_ref(f);
        let c = crate::diff::counts(one);
        let st = crate::diff::line_stats(one);
        let mut meta = vec![
            format!("+{} −{}", st.added, st.removed),
            format!("{}/{} decided", c.total - c.pending, c.total),
        ];
        if let Some(by) = r.turn.as_ref().and_then(|t| t.subagent_authors(&f.path)) {
            meta.push(format!("by {by}"));
        }
        let late = unchecked.contains(f.path.as_str());
        if late {
            meta.push("edited after the last check".into());
        }
        let tone = if late {
            Tone::Warn
        } else if c.pending == 0 {
            Tone::Dim
        } else {
            Tone::Text
        };
        s.lines.push(
            Line::new(tone, f.path.clone())
                .meta(meta.join(" · "))
                .to(Some(Target::File(fi))),
        );
    }
    s
}

/// What the agent did, in order: its edits and the commands it ran, with whether
/// the checks it ran back up the edits.
fn timeline(r: &Review, t: &TurnInfo) -> Section {
    let v = t.verify();
    let tone = match &v {
        Verify::Failing(_) => Tone::Bad,
        Verify::Stale(_) | Verify::Nothing => Tone::Warn,
        Verify::Passed { tests: false, .. } => Tone::Warn,
        Verify::Passed { .. } => Tone::Good,
        Verify::NoEdits => Tone::Dim,
    };
    let mut s = Section::new("Did the agent check its work?");
    s.aside = true;
    s.lines.push(Line::new(tone, v.long()));
    // Shown up front: the last few checks, the failure the verdict is about, and
    // edits no check covers. The rest of the timeline is there on request.
    let mut recent: Vec<usize> = t
        .commands
        .iter()
        .filter(|c| c.kind != CmdKind::Other)
        .map(|c| c.seq)
        .collect();
    recent.sort_unstable();
    let recent = &recent[recent.len().saturating_sub(CHECKS_SHOWN)..];
    let through = t.checked_through().unwrap_or(0);
    // The failure to open: the one the verdict above is about.
    let failing = match &v {
        Verify::Failing(c) => Some(c.seq),
        _ => None,
    };
    enum Step<'a> {
        Edit(&'a crate::turn::Edit),
        Cmd(&'a crate::turn::Cmd),
    }
    let mut steps: Vec<(usize, Step)> = t
        .edits
        .iter()
        .map(|e| (e.seq, Step::Edit(e)))
        .chain(t.commands.iter().map(|c| (c.seq, Step::Cmd(c))))
        .collect();
    steps.sort_by_key(|(seq, _)| *seq);
    let file_idx: HashMap<&str, usize> = r
        .files
        .iter()
        .enumerate()
        .map(|(fi, f)| (f.path.as_str(), fi))
        .collect();
    let by = |b: Option<&str>| b.map(|b| format!("by {b}")).unwrap_or_default();
    let mut i = 0;
    while i < steps.len() {
        match &steps[i].1 {
            Step::Edit(e) => {
                // Edits to one file in a row read as one step.
                let mut n = 1;
                while let Some((_, Step::Edit(next))) = steps.get(i + n)
                    && next.path == e.path
                    && next.by == e.by
                {
                    n += 1;
                }
                let last = steps[i + n - 1].0;
                let path = e.path.as_deref().unwrap_or("a file outside the repository");
                let mut meta = Vec::new();
                if n > 1 {
                    meta.push(format!("{n} edits"));
                }
                if !by(e.by.as_deref()).is_empty() {
                    meta.push(by(e.by.as_deref()));
                }
                let late = last > through;
                if late {
                    meta.push("not checked after".into());
                }
                let target = e
                    .path
                    .as_deref()
                    .and_then(|p| file_idx.get(p).copied())
                    .map(Target::File);
                s.lines.push(
                    Line::new(
                        if late { Tone::Warn } else { Tone::Text },
                        format!("edited {path}"),
                    )
                    .meta(meta.join(" · "))
                    .to(target)
                    .minor(!late),
                );
                i += n;
            }
            Step::Cmd(c) => {
                // Routine commands in a row (reading files, searching) read as one
                // step that opens to list them.
                let mut n = 0;
                while let Some((_, Step::Cmd(next))) = steps.get(i + n)
                    && next.kind == CmdKind::Other
                    && next.by == c.by
                {
                    n += 1;
                }
                if n >= ROUTINE_RUN {
                    let list: Vec<String> = steps[i..i + n]
                        .iter()
                        .filter_map(|(_, st)| match st {
                            Step::Cmd(c) => Some(format!("$ {}", c.short(200))),
                            Step::Edit(_) => None,
                        })
                        .collect();
                    s.lines.push(
                        Line::new(Tone::Dim, format!("ran {n} other commands"))
                            .meta(by(c.by.as_deref()))
                            .detail(&list.join("\n"), false)
                            .minor(true),
                    );
                    i += n;
                    continue;
                }
                let (tone, text) = if c.kind == CmdKind::Other {
                    (Tone::Dim, format!("ran {}", c.short(CMD_SHOWN)))
                } else {
                    let (mark, tone) = match c.ok {
                        Some(true) => ("passed", Tone::Good),
                        Some(false) => ("failed", Tone::Bad),
                        None => ("no result", Tone::Dim),
                    };
                    (
                        tone,
                        format!("{mark} {}: {}", c.kind.label(), c.short(CMD_SHOWN)),
                    )
                };
                s.lines.push(
                    Line::new(tone, text)
                        .meta(by(c.by.as_deref()))
                        .detail(
                            &format!("$ {}\n{}", c.command.trim(), c.output),
                            failing == Some(c.seq),
                        )
                        .minor(
                            c.kind == CmdKind::Other
                                || !(recent.contains(&c.seq) || failing == Some(c.seq)),
                        ),
                );
                i += 1;
            }
        }
    }
    s
}

fn own_checks(r: &Review) -> Option<Section> {
    if r.checks.list.is_empty() {
        return None;
    }
    let mut s = Section::new("Your checks");
    s.aside = true;
    for c in &r.checks.list {
        s.lines.push(match &c.state {
            State::Running => Line::new(Tone::Dim, format!("running: {}", c.command)),
            State::Done {
                ok: true,
                secs,
                output,
            } => Line::new(Tone::Good, format!("passed: {}", c.command))
                .meta(format!("{secs:.1}s"))
                .detail(output, false),
            State::Done { output, secs, .. } => {
                Line::new(Tone::Bad, format!("failed: {}", c.command))
                    .meta(format!("{secs:.1}s"))
                    .detail(output, true)
            }
        });
    }
    s.lines.push(Line::new(
        Tone::Dim,
        "Run on the agent's version. Failures go in the feedback if you send any.",
    ));
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Source;
    use crate::turn::{Cmd, CmdKind, Edit, TurnInfo};

    #[test]
    fn summarizes_the_turn() {
        let mut r = Review::new(Vec::new(), false, Source::Worktree);
        assert!(sections(&r).is_empty());
        assert_eq!(headline(&r), None);
        r.turn = Some(TurnInfo {
            prompt: Some("fix   the\nlimiter".into()),
            commands: vec![Cmd {
                command: "cargo test".into(),
                kind: CmdKind::Test,
                ok: Some(true),
                output: String::new(),
                seq: 1,
                by: None,
            }],
            edits: vec![Edit {
                seq: 2,
                path: None,
                by: None,
            }],
            ..TurnInfo::default()
        });
        r.agent_message = Some("Done.".into());
        let s = sections(&r);
        let titles: Vec<_> = s.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            [
                "What you asked",
                "Did the agent check its work?",
                "What the agent said"
            ]
        );
        assert_eq!(
            headline(&r),
            Some((Tone::Warn, "edited after last test".into()))
        );
        assert_eq!(prompt_line(&r, 8).as_deref(), Some("fix the…"));
    }

    fn cmd(command: &str, kind: CmdKind, ok: bool, seq: usize) -> Cmd {
        Cmd {
            command: command.into(),
            kind,
            ok: Some(ok),
            output: format!("output of {command}"),
            seq,
            by: None,
        }
    }

    fn edit(path: &str, seq: usize) -> Edit {
        Edit {
            seq,
            path: Some(path.into()),
            by: None,
        }
    }

    #[test]
    fn lays_out_the_turn_in_order() {
        let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n\
                     diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let files = crate::diff::files_from_patch(patch, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);
        r.turn = Some(TurnInfo {
            prompt: Some("fix it".into()),
            commands: vec![
                cmd("ls", CmdKind::Other, true, 1),
                cmd("cargo test", CmdKind::Test, false, 4),
                cmd("cargo test", CmdKind::Test, true, 6),
            ],
            edits: vec![edit("a.rs", 2), edit("a.rs", 3), edit("b.rs", 7)],
            ..TurnInfo::default()
        });
        let s = sections(&r);
        let titles: Vec<_> = s.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            ["What you asked", "Files", "Did the agent check its work?"]
        );

        // b.rs was edited after the passing test; both lead to their file.
        let files = &s[1];
        assert!(files.aside);
        assert_eq!(files.lines[0].tone, Tone::Text);
        assert_eq!(files.lines[0].target, Some(Target::File(0)));
        assert_eq!(files.lines[1].tone, Tone::Warn);
        assert!(
            files.lines[1]
                .meta
                .as_deref()
                .unwrap()
                .contains("after the last check")
        );

        // Every command shows, in order with the edits; repeated edits to a file are
        // one step.
        let steps: Vec<_> = s[2].lines[1..].iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            steps,
            [
                "ran ls",
                "edited a.rs",
                "failed test: cargo test",
                "passed test: cargo test",
                "edited b.rs",
            ]
        );
        let a = &s[2].lines[2];
        assert_eq!(a.meta.as_deref(), Some("2 edits"));
        assert_eq!(a.target, Some(Target::File(0)));
        // The earlier failure was fixed: its output is there but closed.
        let failed = &s[2].lines[3];
        assert!(failed.detail.is_some() && !failed.open);
        assert_eq!(s[2].lines[5].tone, Tone::Warn);
        // Up front: the verdict, the checks and the unchecked edit. Behind "Show
        // everything": the routine command and the edit a test covered.
        let minor: Vec<_> = s[2].lines.iter().map(|l| l.minor).collect();
        assert_eq!(minor, [false, true, true, false, false, false]);
        assert!(s[2].aside);

        let g = glance(&r);
        assert_eq!(
            g[0],
            (Tone::Warn, "1 file(s) edited after the last test".into())
        );
        assert_eq!(g.last().unwrap().1, "0/2 hunks decided");
    }

    #[test]
    fn opens_the_failure_the_verdict_is_about() {
        let mut r = Review::new(Vec::new(), false, Source::Worktree);
        r.turn = Some(TurnInfo {
            commands: vec![cmd("cargo test", CmdKind::Test, false, 4)],
            edits: vec![edit("a.rs", 2)],
            ..TurnInfo::default()
        });
        let s = sections(&r);
        assert_eq!(s[0].lines[0].tone, Tone::Bad);
        // Not a file of the review: nothing to click.
        assert_eq!(s[0].lines[1].target, None);
        let failed = &s[0].lines[2];
        assert_eq!(failed.tone, Tone::Bad);
        assert!(failed.open);
        assert_eq!(
            failed.detail.as_deref(),
            Some("$ cargo test\noutput of cargo test")
        );
    }

    #[test]
    fn agent_notes_renders_file_summaries_and_counts_accurately() {
        let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ a/a.rs\n@@ -1 +1 @@\n-x\n+y\n\
                     diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ a/b.rs\n@@ -1 +1 @@\n-x\n+y\n";
        let files = crate::diff::files_from_patch(patch, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);

        // Whitespace-only file summary produces no section.
        r.notes = crate::notes::Placed {
            file_summary: vec!["   ".into(), String::new()],
            by_file: vec![Vec::new(), Vec::new()],
            ..Default::default()
        };
        assert!(agent_notes(&r).is_none());

        // File summaries alone are rendered as file-targeted lines (never an empty section).
        r.notes.file_summary[0] = "Refactored parser".into();
        let sec = agent_notes(&r).expect("section with file summary");
        assert_eq!(sec.lines.len(), 1);
        assert_eq!(sec.lines[0].text, "Refactored parser");
        assert_eq!(sec.lines[0].target, Some(Target::File(0)));

        // 29 by_file notes + 1 file_summary = 30 total: no overflow footer.
        for i in 0..29 {
            r.notes.by_file[0].push((
                Some(0),
                crate::notes::Note {
                    summary: format!("note {i}"),
                    ..Default::default()
                },
            ));
        }
        let sec = agent_notes(&r).unwrap();
        assert_eq!(sec.lines.len(), NOTES_LISTED);
        assert!(!sec.lines.last().unwrap().text.contains("more"));

        // Adding 2 more items (1 file_summary on b.rs + 1 annotation) -> "…and 2 more".
        r.notes.file_summary[1] = "Updated helper".into();
        r.notes.by_file[1].push((
            Some(0),
            crate::notes::Note {
                summary: "extra note".into(),
                ..Default::default()
            },
        ));
        let sec = agent_notes(&r).unwrap();
        assert_eq!(sec.lines.len(), NOTES_LISTED + 1);
        assert!(sec.lines.last().unwrap().text.contains("…and 2 more"));
    }

    #[test]
    fn brief_indexes_files_and_unchecked_edits_accurately() {
        let mut patch = String::new();
        for i in 0..40 {
            patch.push_str(&format!(
                "diff --git a/f{i:02}.rs b/f{i:02}.rs\n--- a/f{i:02}.rs\n+++ b/f{i:02}.rs\n@@ -1 +1 @@\n-x\n+y\n"
            ));
        }
        let files = crate::diff::files_from_patch(&patch, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);
        r.turn = Some(TurnInfo {
            commands: vec![cmd("cargo test", CmdKind::Test, true, 5)],
            edits: vec![
                edit("f00.rs", 1),
                edit("f39.rs", 10),
                edit("outside.rs", 11),
            ],
            ..TurnInfo::default()
        });
        let secs = sections(&r);
        let files_sec = secs.iter().find(|s| s.title == "Files").unwrap();
        assert_eq!(files_sec.lines[0].tone, Tone::Text);
        assert_eq!(files_sec.lines[39].tone, Tone::Warn);
        let tl = secs
            .iter()
            .find(|s| s.title == "Did the agent check its work?")
            .unwrap();
        assert!(
            tl.lines
                .iter()
                .any(|l| l.text == "edited f39.rs" && l.target == Some(Target::File(39)))
        );
        assert!(
            tl.lines
                .iter()
                .any(|l| l.text == "edited outside.rs" && l.target.is_none())
        );
        let g = glance(&r);
        assert_eq!(
            g[0],
            (Tone::Warn, "1 file(s) edited after the last test".into())
        );
    }

    #[test]
    fn has_sections_matches_sections_non_empty() {
        let empty = Review::new(Vec::new(), false, Source::Worktree);
        assert_eq!(has_sections(&empty), !sections(&empty).is_empty());
        assert!(!has_sections(&empty));

        let mut with_msg = Review::new(Vec::new(), false, Source::Worktree);
        with_msg.agent_message = Some("done".into());
        assert_eq!(has_sections(&with_msg), !sections(&with_msg).is_empty());
        assert!(has_sections(&with_msg));

        let mut with_summary = Review::new(Vec::new(), false, Source::Worktree);
        with_summary.notes.summary = "Refactored auth".into();
        assert_eq!(
            has_sections(&with_summary),
            !sections(&with_summary).is_empty()
        );
        assert!(has_sections(&with_summary));

        let mut with_others = Review::new(Vec::new(), false, Source::Worktree);
        with_others.notes.others.push((
            "old.rs".into(),
            crate::notes::Note {
                summary: "touched".into(),
                ..Default::default()
            },
        ));
        assert_eq!(
            has_sections(&with_others),
            !sections(&with_others).is_empty()
        );
        assert!(has_sections(&with_others));

        let mut with_general_prior = Review::new(Vec::new(), false, Source::Worktree);
        with_general_prior.prior.push(crate::followup::Asked {
            id: 0,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
            kind: crate::followup::AskKind::General,
            path: String::new(),
            note: "add tests".into(),
            line: None,
        });
        assert_eq!(
            has_sections(&with_general_prior),
            !sections(&with_general_prior).is_empty()
        );
        assert!(has_sections(&with_general_prior));

        let mut with_turn = Review::new(Vec::new(), false, Source::Worktree);
        with_turn.turn = Some(TurnInfo::default());
        assert_eq!(has_sections(&with_turn), !sections(&with_turn).is_empty());
        assert!(has_sections(&with_turn));
    }

    #[test]
    fn has_sections_covers_tour_file_notes_unaddressed_and_checks() {
        let mut with_tour = Review::new(Vec::new(), false, Source::Worktree);
        with_tour.notes.tour.push(crate::notes::PlacedTourStep {
            number: 1,
            title: "Start here".into(),
            description: String::new(),
            file: 0,
            hunk: None,
        });
        assert_eq!(has_sections(&with_tour), !sections(&with_tour).is_empty());
        assert!(has_sections(&with_tour));

        let files = crate::diff::files_from_patch(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n",
            None,
        )
        .unwrap();
        let mut with_file_note = Review::new(files, false, Source::Worktree);
        with_file_note.notes.file_summary = vec!["Renamed x".into()];
        with_file_note.notes.by_file = vec![Vec::new()];
        assert_eq!(
            has_sections(&with_file_note),
            !sections(&with_file_note).is_empty()
        );
        assert!(has_sections(&with_file_note));

        let mut with_unaddressed = Review::new(Vec::new(), false, Source::Worktree);
        with_unaddressed.prior.push(crate::followup::Asked {
            id: 0,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
            kind: crate::followup::AskKind::Comment,
            path: "a.rs".into(),
            note: "fix me".into(),
            line: Some(1),
        });
        with_unaddressed.linked.unaddressed.push(0);
        assert_eq!(
            has_sections(&with_unaddressed),
            !sections(&with_unaddressed).is_empty()
        );
        assert!(has_sections(&with_unaddressed));
    }
}
