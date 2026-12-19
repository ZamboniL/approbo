// SPDX-License-Identifier: GPL-3.0-or-later
//! Notes the agent writes about its own changes: why it made a change, what to
//! look at, an answer to a question you asked in your last review.
//!
//! The agent writes them with `approbo note` while it works, into
//! `.git/approbo/notes.json`. An open review picks them up within a second, and
//! shows each one over the hunk it's about, next to approbo's own risk flags, so
//! you see the agent's claim and approbo's check side by side. Notes about files
//! that aren't in the review are listed in the Turn panel. Submitting a review
//! clears the notes it showed: they were about that version of the change.
//!
//! Each note, tour step and summary written inside an agent session carries that
//! session's id, and a session's review shows only its own (plus notes written
//! outside any session), so parallel sessions in one repo stay apart.
//!
//! The file format is Hunk's agent-context sidecar (`version`, `summary`, `files[]`
//! with `path`, `summary` and `annotations[]` of `newRange`/`oldRange`, `summary`,
//! `rationale`, `author`), so a file written for Hunk loads as it is, with
//! `--agent-context FILE` or `approbo note --stdin`. approbo adds `hunk` (a
//! 1-based hunk number) as a third way to anchor a note. Hunk's batch format for
//! live comments (`{"comments": [{"filePath", "newLine", "summary", ...}]}`) is
//! read too.

use crate::diff::FileDiff;
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One step of an agent-guided walkthrough of the change.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TourStep {
    /// Short chapter title, e.g. "Add token bucket state".
    pub title: String,
    /// Optional longer explanation of why this step matters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Repo-relative, `/`-separated file path.
    pub path: String,
    /// Optional 1-based inclusive line range in the new version of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_range: Option<[usize; 2]>,
    /// Optional 1-based hunk number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk: Option<usize>,
    /// The agent session that wrote it; empty when it wasn't written in one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
}

/// The notes file: Hunk's agent-context format.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NoteFile {
    #[serde(default = "one")]
    pub version: u32,
    /// What the whole change is about.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default)]
    pub files: Vec<FileNotes>,
    /// Ordered walkthrough steps across files and hunks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tour: Vec<TourStep>,
    /// What the change is about, per agent session that wrote a summary.
    #[serde(
        default,
        rename = "sessionSummaries",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub session_summaries: BTreeMap<String, String>,
}

fn one() -> u32 {
    1
}

impl Default for NoteFile {
    fn default() -> NoteFile {
        NoteFile {
            version: 1,
            summary: String::new(),
            files: Vec::new(),
            tour: Vec::new(),
            session_summaries: BTreeMap::new(),
        }
    }
}

/// The agent's notes on one file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FileNotes {
    /// Repo-relative, `/`-separated. For a rename, either side's path.
    pub path: String,
    /// What changed in this file and why.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// What changed in this file and why, per agent session that wrote a summary.
    #[serde(
        default,
        rename = "sessionSummaries",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub session_summaries: BTreeMap<String, String>,
    #[serde(default)]
    pub annotations: Vec<Note>,
}

/// One note: its headline, what it's anchored to, and who wrote it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    /// Lines of the new version it's about, 1-based and inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_range: Option<[usize; 2]>,
    /// Lines of the old version (for code that was removed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_range: Option<[usize; 2]>,
    /// The hunk it's about, 1-based, as numbered in the review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk: Option<usize>,
    /// The headline.
    pub summary: String,
    /// Why: the longer explanation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rationale: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// `low`, `medium` or `high`: how sure the agent is of the change.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub confidence: String,
    /// The agent session that wrote it; empty when it wasn't written in one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
}

impl Note {
    /// "lines 12-14", "line 3", "removed lines 7-9", "hunk 2", or "" for the file.
    pub fn place(&self) -> String {
        let span = |side: &str, [a, b]: [usize; 2]| {
            if a == b {
                format!("{side}line {a}")
            } else {
                format!("{side}lines {a}-{b}")
            }
        };
        match (self.new_range, self.old_range, self.hunk) {
            (Some(r), _, _) => span("", r),
            (None, Some(r), _) => span("removed ", r),
            (None, None, Some(h)) => format!("hunk {h}"),
            _ => String::new(),
        }
    }

    /// The headline with its author: "Claude: Retry on 503 only".
    pub fn headline(&self) -> String {
        let who = if self.author.trim().is_empty() {
            "Agent"
        } else {
            self.author.trim()
        };
        let mut s = format!("{who}: {}", self.summary.trim());
        if !self.confidence.is_empty() {
            s.push_str(&format!(" ({} confidence)", self.confidence));
        }
        s
    }
}

/// Hunk's batch format for live comments.
#[derive(Deserialize)]
struct Batch {
    comments: Vec<BatchItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchItem {
    file_path: String,
    #[serde(default)]
    new_line: Option<usize>,
    #[serde(default)]
    old_line: Option<usize>,
    #[serde(default, alias = "hunkNumber")]
    hunk: Option<usize>,
    summary: String,
    #[serde(default)]
    rationale: String,
    #[serde(default)]
    author: String,
}

/// Normalize a repo-relative path from a JSON batch: convert Windows separators
/// before stripping leading `./` prefixes, and trim surrounding whitespace.
pub(crate) fn normalize_batch_path(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
}

/// Parse notes in any of the accepted formats: the sidecar file, Hunk's batch of
/// live comments, or a bare list of `{ "path", ... }` file entries.
pub fn parse(text: &str) -> Result<NoteFile, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let mut nf = if v.get("comments").is_some() {
        let b: Batch = serde_json::from_value(v).map_err(|e| format!("comments: {e}"))?;
        let mut nf = NoteFile::default();
        for c in b.comments {
            let note = Note {
                new_range: c.new_line.map(|l| [l, l]),
                old_range: c.old_line.map(|l| [l, l]),
                hunk: c.hunk,
                summary: c.summary,
                rationale: c.rationale,
                author: c.author,
                confidence: String::new(),
                session: String::new(),
            };
            nf.add(&normalize_batch_path(&c.file_path), note);
        }
        nf
    } else if v.is_array() {
        let files: Vec<FileNotes> = serde_json::from_value(v).map_err(|e| format!("files: {e}"))?;
        NoteFile {
            files,
            ..NoteFile::default()
        }
    } else {
        serde_json::from_value(v).map_err(|e| e.to_string())?
    };
    for f in &mut nf.files {
        f.path = normalize_batch_path(&f.path);
    }
    nf.coalesce_files();
    for s in &mut nf.tour {
        s.path = normalize_batch_path(&s.path);
    }
    nf.validate()?;
    Ok(nf)
}

impl NoteFile {
    fn coalesce_files(&mut self) {
        let raw = std::mem::take(&mut self.files);
        for f in raw {
            let entry = self.entry(&f.path);
            if !f.summary.trim().is_empty() {
                entry.summary = f.summary;
            }
            entry.session_summaries.extend(f.session_summaries);
            for n in f.annotations {
                if !entry.annotations.contains(&n) {
                    entry.annotations.push(n);
                }
            }
        }
    }

    fn validate(&self) -> Result<(), String> {
        for f in &self.files {
            if f.path.trim().is_empty() {
                return Err("a file entry has no path".into());
            }
            for n in &f.annotations {
                if n.summary.trim().is_empty() {
                    return Err(format!("a note on {} has no summary", f.path));
                }
                if n.hunk == Some(0) {
                    return Err(format!("a note on {} has hunk 0: hunks start at 1", f.path));
                }
                for [a, b] in n.new_range.iter().chain(&n.old_range) {
                    if *a == 0 || b < a {
                        return Err(format!(
                            "a note on {} has the range [{a}, {b}]: lines start at 1 and \
                             the end can't come before the start",
                            f.path
                        ));
                    }
                }
            }
        }
        for step in &self.tour {
            if step.path.trim().is_empty() {
                return Err("a tour step has no path".into());
            }
            if step.title.trim().is_empty() {
                return Err(format!("a tour step on {} has no title", step.path));
            }
            if step.hunk == Some(0) {
                return Err(format!(
                    "a tour step on {} has hunk 0: hunks start at 1",
                    step.path
                ));
            }
            if let Some([a, b]) = step.new_range
                && (a == 0 || b < a)
            {
                return Err(format!(
                    "a tour step on {} has the range [{a}, {b}]: lines start at 1 and \
                     the end can't come before the start",
                    step.path
                ));
            }
        }
        Ok(())
    }

    fn entry(&mut self, path: &str) -> &mut FileNotes {
        let i = match self.files.iter().position(|f| f.path == path) {
            Some(i) => i,
            None => {
                self.files.push(FileNotes {
                    path: path.to_owned(),
                    ..FileNotes::default()
                });
                self.files.len() - 1
            }
        };
        &mut self.files[i]
    }

    /// Add a note about `path`. The same note written twice is kept once.
    pub fn add(&mut self, path: &str, note: Note) {
        let e = self.entry(path);
        if !e.annotations.contains(&note) {
            e.annotations.push(note);
        }
    }

    /// Set the summary of `path` for `session` (or repo-wide when `session` is empty).
    pub fn set_file_summary_for(&mut self, session: &str, path: &str, summary: &str) {
        let summary = summary.trim().to_owned();
        let e = self.entry(path);
        if session.is_empty() {
            e.summary = summary;
        } else {
            e.session_summaries.insert(session.to_owned(), summary);
        }
    }

    /// Set the summary of `path`.
    pub fn set_file_summary(&mut self, path: &str, summary: &str) {
        self.set_file_summary_for("", path, summary);
    }

    /// Append a guided tour step. Duplicate steps are skipped. Returns the 1-based step number.
    pub fn add_tour(&mut self, step: TourStep) -> usize {
        if let Some(i) = self.tour.iter().position(|s| s == &step) {
            return i + 1;
        }
        self.tour.push(step);
        self.tour.len()
    }

    /// Set what the change is about: for `session` when the note comes from an
    /// agent session, for the whole repo otherwise.
    pub fn set_summary(&mut self, session: &str, text: &str) {
        let text = text.trim().to_owned();
        if session.is_empty() {
            self.summary = text;
        } else {
            self.session_summaries.insert(session.to_owned(), text);
        }
    }

    /// Mark every note, tour step and summary of `self` that has no session as
    /// written by `session`. Nothing changes when `session` is empty.
    pub fn tag_session(&mut self, session: &str) {
        if session.is_empty() {
            return;
        }
        for f in &mut self.files {
            for n in &mut f.annotations {
                if n.session.is_empty() {
                    n.session = session.to_owned();
                }
            }
            if !f.summary.trim().is_empty() {
                let summary = std::mem::take(&mut f.summary);
                f.session_summaries
                    .insert(session.to_owned(), summary.trim().to_owned());
            }
        }
        for s in &mut self.tour {
            if s.session.is_empty() {
                s.session = session.to_owned();
            }
        }
        if !self.summary.trim().is_empty() {
            let summary = std::mem::take(&mut self.summary);
            self.set_summary(session, &summary);
        }
    }

    /// What a review of session `id` shows: its own notes, tour steps and summary,
    /// plus those written outside any session. Notes from other sessions working
    /// in the same repo are left out. With no session, everything is kept.
    pub fn for_session(&self, id: Option<&str>) -> NoteFile {
        let Some(id) = id else {
            return self.clone();
        };
        let mine = |s: &str| s.is_empty() || s == id;
        let mut out = self.clone();
        for f in &mut out.files {
            f.annotations.retain(|n| mine(&n.session));
            if let Some(s) = f.session_summaries.get(id) {
                f.summary.clone_from(s);
            }
            f.session_summaries.clear();
        }
        out.files
            .retain(|f| !f.annotations.is_empty() || !f.summary.is_empty());
        out.tour.retain(|s| mine(&s.session));
        if let Some(s) = out.session_summaries.get(id) {
            out.summary.clone_from(s);
        }
        out.session_summaries.clear();
        out
    }

    /// Take in every note of `other`.
    pub fn merge(&mut self, other: NoteFile) {
        if !other.summary.trim().is_empty() {
            self.summary = other.summary;
        }
        self.session_summaries.extend(other.session_summaries);
        for f in other.files {
            if !f.summary.trim().is_empty() {
                self.set_file_summary(&f.path, &f.summary);
            }
            for (session, summary) in f.session_summaries {
                self.set_file_summary_for(&session, &f.path, &summary);
            }
            for n in f.annotations {
                self.add(&f.path, n);
            }
        }
        for step in other.tour {
            self.add_tour(step);
        }
    }

    /// Drop the notes about `paths`, and the summary once no file is left.
    pub fn forget(&mut self, paths: &[&str]) {
        self.forget_for(paths, None);
    }

    /// Drop the notes about `paths` that a review of session `id` showed (see
    /// [`NoteFile::for_session`]): other sessions' notes on the same files stay.
    /// A summary goes once nothing it was about is left.
    pub fn forget_for(&mut self, paths: &[&str], id: Option<&str>) {
        let gone = |path: &str, session: &str| {
            paths.contains(&path) && id.is_none_or(|id| session.is_empty() || session == id)
        };
        for f in &mut self.files {
            let path = f.path.as_str();
            f.annotations.retain(|n| !gone(path, &n.session));
            if paths.contains(&path) {
                f.summary.clear();
                match id {
                    Some(sid) => {
                        f.session_summaries.remove(sid);
                    }
                    None => {
                        f.session_summaries.clear();
                    }
                }
            }
        }
        self.files.retain(|f| {
            !f.annotations.is_empty() || !f.summary.is_empty() || !f.session_summaries.is_empty()
        });
        self.tour.retain(|s| !gone(&s.path, &s.session));
        let left = |session: &str| {
            self.files.iter().any(|f| {
                f.session_summaries.contains_key(session)
                    || f.annotations.iter().any(|n| n.session == session)
            }) || self.tour.iter().any(|s| s.session == session)
        };
        match id {
            Some(sid) => {
                if !left(sid) {
                    self.session_summaries.remove(sid);
                }
            }
            None => {
                self.session_summaries.retain(|s, _| left(s));
            }
        }
        if self.files.is_empty() && self.tour.is_empty() {
            self.summary.clear();
        }
    }

    /// Whether the file holds no summary, tour steps, or notes.
    pub fn is_empty(&self) -> bool {
        self.summary.trim().is_empty()
            && self.session_summaries.is_empty()
            && self.files.is_empty()
            && self.tour.is_empty()
    }

    /// How many notes, file summaries, and tour steps.
    pub fn count(&self) -> usize {
        self.files
            .iter()
            .map(|f| {
                f.annotations.len()
                    + usize::from(!f.summary.is_empty())
                    + f.session_summaries
                        .values()
                        .filter(|s| !s.is_empty())
                        .count()
            })
            .sum::<usize>()
            + self.tour.len()
    }
}

/// `.git/approbo/notes.json`.
pub fn path(repo: &Path) -> Option<PathBuf> {
    Some(store::dir(repo)?.join("notes.json"))
}

/// The repo's notes; empty when there are none or the file can't be read.
pub fn load(repo: &Path) -> NoteFile {
    path(repo)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| parse(&t).ok())
        .unwrap_or_default()
}

/// Write the repo's notes; an empty set removes the file.
pub fn save(repo: &Path, notes: &NoteFile) -> Result<(), String> {
    let p = path(repo).ok_or("not inside a git repository")?;
    if notes.is_empty() {
        return match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let text = serde_json::to_string_pretty(notes).map_err(|e| e.to_string())?;
    store::write_atomic(&p, text).map_err(|e| format!("{}: {e}", p.display()))
}

/// The repo's notes for changing them: an error, rather than an empty set, when
/// the file is there but can't be read, so a change doesn't wipe it.
fn load_strict(p: &Path) -> Result<NoteFile, String> {
    match std::fs::read_to_string(p) {
        Ok(t) if t.trim().is_empty() => Ok(NoteFile::default()),
        Ok(t) => parse(&t).map_err(|e| {
            format!(
                "{} can't be read ({e}); fix or delete it, approbo won't overwrite it",
                p.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NoteFile::default()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// Change the repo's notes in place. Holds an OS lock on `notes.lock` from
/// reading to writing: an agent often runs several `approbo note` commands at
/// once, and without it each would write back what it read, dropping the
/// others' notes.
pub fn update(repo: &Path, f: impl FnOnce(&mut NoteFile)) -> Result<(), String> {
    let p = path(repo).ok_or("not inside a git repository")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let lock_path = p.with_file_name("notes.lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    lock.lock()
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    let mut n = load_strict(&p)?;
    f(&mut n);
    save(repo, &n)
}

/// A guided tour step resolved onto a file (and optionally a hunk) in the review.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedTourStep {
    /// 1-based step number in the tour.
    pub number: usize,
    pub title: String,
    pub description: String,
    pub file: usize,
    pub hunk: Option<usize>,
}

/// The notes as placed in a review: each one on the hunk it's about, or on its
/// file.
#[derive(Clone, Debug, Default)]
pub struct Placed {
    /// What the whole change is about.
    pub summary: String,
    /// Per file of the review: (hunk or `None` for the file, note).
    pub by_file: Vec<Vec<(Option<usize>, Note)>>,
    /// File summaries, per file of the review.
    pub file_summary: Vec<String>,
    /// Ordered guided tour steps that matched files in this review.
    pub tour: Vec<PlacedTourStep>,
    /// Notes, file summaries and tour steps about files that aren't in this
    /// review, e.g. ones already approved: `(path, note)`, so the review can still
    /// show them.
    pub others: Vec<(String, Note)>,
}

impl Placed {
    /// Tour steps anchored to hunk `hi` of file `fi`.
    pub fn tour_on_hunk(&self, fi: usize, hi: usize) -> impl Iterator<Item = &PlacedTourStep> {
        self.tour
            .iter()
            .filter(move |s| s.file == fi && s.hunk == Some(hi))
    }

    /// Tour steps anchored to file `fi` as a whole (no specific hunk).
    pub fn tour_on_file(&self, fi: usize) -> impl Iterator<Item = &PlacedTourStep> {
        self.tour
            .iter()
            .filter(move |s| s.file == fi && s.hunk.is_none())
    }
    /// The notes placed on hunk `hi` of file `fi`.
    pub fn on_hunk(&self, fi: usize, hi: usize) -> impl Iterator<Item = &Note> {
        self.by_file
            .get(fi)
            .into_iter()
            .flatten()
            .filter(move |(h, _)| *h == Some(hi))
            .map(|(_, n)| n)
    }

    /// The notes on file `fi` as a whole.
    pub fn on_file(&self, fi: usize) -> impl Iterator<Item = &Note> {
        self.by_file
            .get(fi)
            .into_iter()
            .flatten()
            .filter(|(h, _)| h.is_none())
            .map(|(_, n)| n)
    }

    /// The agent's summary of file `fi`, if it wrote one.
    pub fn summary_of(&self, fi: usize) -> Option<&str> {
        self.file_summary
            .get(fi)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }

    /// The files the notes in [`Placed::others`] are about, each once.
    pub fn other_paths(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.others.iter().map(|(p, _)| p.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Notes placed in the review, file summaries included.
    pub fn total(&self) -> usize {
        self.by_file.iter().map(Vec::len).sum::<usize>()
            + self
                .file_summary
                .iter()
                .filter(|s| !s.trim().is_empty())
                .count()
    }

    /// Hunks with a note, in review order, for jumping between them.
    pub fn noted_hunks(&self) -> Vec<(usize, usize)> {
        let mut v: Vec<(usize, usize)> = self
            .by_file
            .iter()
            .enumerate()
            .flat_map(|(fi, ns)| ns.iter().filter_map(move |(h, _)| h.map(|h| (fi, h))))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// Distance from line index `at` to the span `r` (0 inside it).
fn distance(r: &std::ops::Range<usize>, at: usize) -> usize {
    if r.contains(&at) || r.start == at {
        0
    } else if at < r.start {
        r.start - at
    } else {
        at + 1 - r.end
    }
}

/// Place `notes` on the hunks of `files`. A note with lines goes to the hunk that
/// shows them, or the nearest one; a note with a hunk number to that hunk; a note
/// with neither to its file.
pub fn place(notes: &NoteFile, files: &[FileDiff]) -> Placed {
    let mut p = Placed {
        summary: notes.summary.trim().to_owned(),
        by_file: vec![Vec::new(); files.len()],
        file_summary: vec![String::new(); files.len()],
        tour: Vec::new(),
        others: Vec::new(),
    };
    for fnotes in &notes.files {
        let Some(fi) = files
            .iter()
            .position(|f| f.path == fnotes.path || f.old_path.as_deref() == Some(&fnotes.path))
        else {
            if !fnotes.summary.is_empty() {
                let summary = Note {
                    summary: fnotes.summary.clone(),
                    ..Note::default()
                };
                p.others.push((fnotes.path.clone(), summary));
            }
            for n in &fnotes.annotations {
                p.others.push((fnotes.path.clone(), n.clone()));
            }
            continue;
        };
        let f = &files[fi];
        if !fnotes.summary.is_empty() {
            p.file_summary[fi].clone_from(&fnotes.summary);
        }
        for n in &fnotes.annotations {
            let nearest = |line: usize, old: bool| {
                let at = line.saturating_sub(1);
                f.hunks
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, h)| distance(if old { &h.ctx_old } else { &h.ctx_new }, at))
                    .map(|(hi, _)| hi)
            };
            let hunk = match (n.new_range, n.old_range, n.hunk) {
                (Some([a, _]), _, _) => nearest(a, false),
                (None, Some([a, _]), _) => nearest(a, true),
                (None, None, Some(h)) => (h >= 1 && h <= f.hunks.len()).then(|| h - 1),
                _ => None,
            };
            p.by_file[fi].push((hunk, n.clone()));
        }
    }
    for step in &notes.tour {
        let Some(fi) = files
            .iter()
            .position(|f| f.path == step.path || f.old_path.as_deref() == Some(&step.path))
        else {
            let as_note = Note {
                new_range: step.new_range,
                hunk: step.hunk,
                summary: step.title.clone(),
                rationale: step.description.clone(),
                session: step.session.clone(),
                ..Note::default()
            };
            p.others.push((step.path.clone(), as_note));
            continue;
        };
        let f = &files[fi];
        let hunk = match (step.new_range, step.hunk) {
            (Some([a, _]), _) => {
                let at = a.saturating_sub(1);
                f.hunks
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, h)| distance(&h.ctx_new, at))
                    .map(|(hi, _)| hi)
            }
            (None, Some(h)) => (h >= 1 && h <= f.hunks.len()).then(|| h - 1),
            (None, None) => None,
        };
        let number = p.tour.len() + 1;
        p.tour.push(PlacedTourStep {
            number,
            title: step.title.trim().to_owned(),
            description: step.description.trim().to_owned(),
            file: fi,
            hunk,
        });
    }
    p
}

/// When the notes file last changed, to notice new notes while a review is open.
pub fn stamp(repo: &Path) -> Option<SystemTime> {
    std::fs::metadata(path(repo)?).ok()?.modified().ok()
}

/// Watches the notes file and reloads it when it changes.
pub struct Live {
    repo: PathBuf,
    stamp: Option<SystemTime>,
    next: std::time::Instant,
    /// Notes from `--agent-context`, kept on every reload.
    extra: NoteFile,
    /// The agent session under review: other sessions' notes are left out.
    session: Option<String>,
}

impl Live {
    /// Follow the notes file of `repo`, adding `extra` (from `--agent-context`).
    pub fn new(repo: &Path, extra: NoteFile) -> Live {
        Live {
            repo: repo.to_path_buf(),
            stamp: stamp(repo),
            next: std::time::Instant::now(),
            extra,
            session: None,
        }
    }

    /// Show only what session `id` wrote (and notes from outside any session).
    pub fn for_session(mut self, id: Option<&str>) -> Live {
        self.session = id.map(str::to_owned);
        self
    }

    /// Everything to show: the repo's notes and the extra ones.
    pub fn read(&self) -> NoteFile {
        let mut n = load(&self.repo).for_session(self.session.as_deref());
        n.merge(self.extra.clone());
        n
    }

    /// The notes, if the file changed since the last look. Looks at most once a
    /// second.
    pub fn changed(&mut self) -> Option<NoteFile> {
        let now = std::time::Instant::now();
        if now < self.next {
            return None;
        }
        self.next = now + std::time::Duration::from_secs(1);
        let s = stamp(&self.repo);
        if s == self.stamp {
            return None;
        }
        self.stamp = s;
        Some(self.read())
    }
}

/// How the agent should call approbo: `approbo` when that's on `PATH` and is this
/// program, else this program's full path.
pub fn command() -> String {
    let exe = std::env::current_exe().ok();
    let name = if cfg!(windows) {
        "approbo.exe"
    } else {
        "approbo"
    };
    let on_path = std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            let c = d.join(name);
            c.is_file()
                && match &exe {
                    Some(e) => std::fs::canonicalize(&c).ok() == std::fs::canonicalize(e).ok(),
                    None => true,
                }
        })
    });
    match exe {
        Some(e) if !on_path && !cfg!(test) => e.display().to_string(),
        _ => "approbo".into(),
    }
}

/// `PATH[:LINE[-END]]` as the agent typed it: the path relative to the repo, and
/// the lines.
pub fn parse_target(
    repo: &Path,
    cwd: &Path,
    spec: &str,
) -> Result<(String, Option<[usize; 2]>), String> {
    let (path, lines) = match spec.rsplit_once(':') {
        Some((p, l))
            if !p.is_empty()
                && l.chars().all(|c| c.is_ascii_digit() || c == '-')
                && !l.is_empty() =>
        {
            let (a, b) = match l.split_once('-') {
                Some((a, b)) => (a, b),
                None => (l, l),
            };
            let a: usize = a.parse().map_err(|_| format!("{spec}: bad line number"))?;
            let b: usize = b.parse().map_err(|_| format!("{spec}: bad line number"))?;
            if a == 0 || b < a {
                return Err(format!(
                    "{spec}: lines start at 1, and the end can't come before the start"
                ));
            }
            (p, Some([a, b]))
        }
        _ => (spec, None),
    };
    let rel = crate::session::repo_path(repo, &cwd.join(path))
        .ok_or_else(|| format!("{path} is outside the repository"))?;
    if rel.is_empty() {
        return Err(format!("{path}: name a file"));
    }
    Ok((rel, lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{compute_hunks, split_lines};
    use crate::git::{Mode, Status};

    fn file(path: &str, old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        }
    }

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";

    #[test]
    fn reads_hunks_sidecar_format() {
        let text = r#"{
            "version": 1,
            "summary": "Rate limiter",
            "files": [{
                "path": "a.txt",
                "summary": "case changes",
                "annotations": [
                    {"newRange": [12, 12], "summary": "uppercase L", "rationale": "spec says so",
                     "author": "sonnet", "tags": ["x"], "confidence": "high"},
                    {"oldRange": [2, 2], "summary": "b went"},
                    {"summary": "the file"}
                ]
            }]
        }"#;
        let n = parse(text).unwrap();
        assert_eq!(n.summary, "Rate limiter");
        assert_eq!(n.count(), 4);
        let p = place(&n, &[file("a.txt", OLD, NEW)]);
        assert_eq!(p.on_hunk(0, 1).count(), 1);
        assert_eq!(p.on_hunk(0, 0).next().unwrap().summary, "b went");
        assert_eq!(p.on_file(0).next().unwrap().summary, "the file");
        assert_eq!(p.summary_of(0), Some("case changes"));
        assert_eq!(p.noted_hunks(), [(0, 0), (0, 1)]);
        assert_eq!(
            p.on_hunk(0, 1).next().unwrap().headline(),
            "sonnet: uppercase L (high confidence)"
        );
    }

    #[test]
    fn reads_hunks_live_comment_batch() {
        let n = parse(
            r#"{"comments":[{"filePath":"a.txt","newLine":2,"summary":"why B"},
                            {"filePath":"a.txt","hunk":2,"summary":"second"},
                            {"filePath":"gone.txt","newLine":1,"summary":"x"}]}"#,
        )
        .unwrap();
        let p = place(&n, &[file("a.txt", OLD, NEW)]);
        assert_eq!(p.on_hunk(0, 0).next().unwrap().summary, "why B");
        assert_eq!(p.on_hunk(0, 1).next().unwrap().summary, "second");
        assert_eq!(p.others.len(), 1);
        assert_eq!(p.others[0].0, "gone.txt");
        assert_eq!(p.others[0].1.summary, "x");
    }

    #[test]
    fn rejects_bad_notes() {
        assert!(parse(r#"{"files":[{"path":"a","annotations":[{"summary":""}]}]}"#).is_err());
        assert!(
            parse(r#"{"files":[{"path":"a","annotations":[{"summary":"x","newRange":[5,2]}]}]}"#)
                .is_err()
        );
        assert!(parse("nope").is_err());
    }

    #[test]
    fn add_merge_and_forget() {
        let mut n = NoteFile::default();
        let note = Note {
            summary: "x".into(),
            ..Note::default()
        };
        n.add("a", note.clone());
        n.add("a", note.clone());
        n.add("b", note);
        n.summary = "all".into();
        assert_eq!(n.count(), 2);
        n.forget(&["a"]);
        assert_eq!(n.files.len(), 1);
        assert_eq!(n.summary, "all");
        n.forget(&["b"]);
        assert!(n.is_empty());
    }

    #[test]
    fn updates_at_once_keep_every_note() {
        let repo = crate::testutil::repo("notes-race");
        std::thread::scope(|s| {
            for i in 0..16 {
                let repo = &repo;
                s.spawn(move || {
                    update(repo, |n| {
                        n.add(
                            &format!("f{i}.rs"),
                            Note {
                                summary: format!("note {i}"),
                                ..Note::default()
                            },
                        );
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(load(&repo).count(), 16);
        // An existing, unlocked lock file left behind on disk does not block updates.
        let lock = path(&repo).unwrap().with_file_name("notes.lock");
        std::fs::File::create(&lock).unwrap();
        update(&repo, |n| n.summary = "after a crash".into()).unwrap();
        assert_eq!(load(&repo).summary, "after a crash");
        // A file that can't be read is left alone.
        let p = path(&repo).unwrap();
        std::fs::write(&p, "{ not json").unwrap();
        assert!(update(&repo, |n| n.summary = "x".into()).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ not json");
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn targets_parse() {
        let repo = crate::testutil::temp_dir("notes-target");
        let repo = std::fs::canonicalize(repo).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/a.rs"), "").unwrap();
        let t = |s: &str| parse_target(&repo, &repo, s);
        assert_eq!(t("src/a.rs:3").unwrap(), ("src/a.rs".into(), Some([3, 3])));
        assert_eq!(
            t("src/a.rs:3-9").unwrap(),
            ("src/a.rs".into(), Some([3, 9]))
        );
        assert_eq!(t("src/a.rs").unwrap(), ("src/a.rs".into(), None));
        assert_eq!(
            parse_target(&repo, &repo.join("src"), "a.rs:1").unwrap(),
            ("src/a.rs".into(), Some([1, 1]))
        );
        assert!(t("src/a.rs:9-3").is_err());
        assert!(t("src/a.rs:0").is_err());
        let _ = std::fs::remove_dir_all(&repo);
    }

    fn by(session: &str, summary: &str) -> Note {
        Note {
            hunk: Some(1),
            summary: summary.into(),
            session: session.into(),
            ..Note::default()
        }
    }

    fn step(session: &str, title: &str) -> TourStep {
        TourStep {
            title: title.into(),
            path: "a".into(),
            session: session.into(),
            ..TourStep::default()
        }
    }

    #[test]
    fn a_session_sees_its_own_notes_and_unsessioned_ones() {
        let mut n = NoteFile::default();
        n.add("a", by("s1", "mine"));
        n.add("a", by("s2", "theirs"));
        n.add("a", by("", "anyone's"));
        n.add("b", by("s2", "theirs only"));
        n.add_tour(step("s1", "my step"));
        n.add_tour(step("s2", "their step"));
        n.set_summary("", "repo");
        n.set_summary("s1", "my change");
        n.set_summary("s2", "their change");

        let mine = n.for_session(Some("s1"));
        let a: Vec<&str> = mine.files[0]
            .annotations
            .iter()
            .map(|n| n.summary.as_str())
            .collect();
        assert_eq!(a, ["mine", "anyone's"]);
        assert_eq!(mine.files.len(), 1, "b only had the other session's note");
        assert_eq!(mine.tour.len(), 1);
        assert_eq!(mine.tour[0].title, "my step");
        assert_eq!(mine.summary, "my change");

        // A session that wrote no summary falls back to the repo's.
        assert_eq!(n.for_session(Some("s3")).summary, "repo");
        // Outside a session everything shows.
        assert_eq!(n.for_session(None), n);
    }

    #[test]
    fn submitting_a_session_keeps_other_sessions_notes() {
        let mut n = NoteFile::default();
        n.add("a", by("s1", "mine"));
        n.add("a", by("s2", "theirs"));
        n.add_tour(step("s1", "my step"));
        n.add_tour(step("s2", "their step"));
        n.set_summary("s1", "my change");
        n.set_summary("s2", "their change");

        n.forget_for(&["a"], Some("s1"));
        assert_eq!(n.files[0].annotations, [by("s2", "theirs")]);
        assert_eq!(n.tour, [step("s2", "their step")]);
        assert!(!n.session_summaries.contains_key("s1"));
        assert_eq!(n.session_summaries["s2"], "their change");

        n.forget_for(&["a"], None);
        assert!(n.is_empty());
    }

    #[test]
    fn a_batch_is_filed_under_the_session_that_sent_it() {
        let mut batch = NoteFile::default();
        batch.add("a", by("", "x"));
        batch.add("a", by("other", "y"));
        batch.add_tour(step("", "t"));
        batch.summary = "what".into();
        batch.tag_session("s1");
        assert_eq!(batch.files[0].annotations[0].session, "s1");
        assert_eq!(batch.files[0].annotations[1].session, "other");
        assert_eq!(batch.tour[0].session, "s1");
        assert!(batch.summary.is_empty());
        assert_eq!(batch.session_summaries["s1"], "what");

        let text = serde_json::to_string(&batch).unwrap();
        assert!(text.contains("\"sessionSummaries\""), "{text}");
        assert_eq!(parse(&text).unwrap(), batch);
    }

    #[test]
    fn forget_for_preserves_other_sessions_summary_only_entries() {
        let mut n = NoteFile::default();
        n.add("a", by("s1", "mine"));
        n.set_summary("s1", "s1 summary");
        // s2 has written a session summary but no file annotations or tour steps yet.
        n.set_summary("s2", "s2 summary");

        n.forget_for(&["a"], Some("s1"));
        assert!(!n.session_summaries.contains_key("s1"));
        assert_eq!(
            n.session_summaries.get("s2").map(String::as_str),
            Some("s2 summary")
        );

        // Unscoped forget still prunes orphaned session summaries.
        n.forget_for(&["a"], None);
        assert!(n.session_summaries.is_empty());
    }

    #[test]
    fn file_summaries_are_scoped_per_session_and_forgotten_per_session() {
        let mut n = NoteFile::default();
        n.set_file_summary_for("s1", "a.rs", "s1 summary");
        n.set_file_summary_for("s2", "a.rs", "s2 summary");
        n.set_file_summary_for("s2", "b.rs", "s2 b summary");
        n.set_summary("s2", "s2 repo summary");
        n.set_file_summary("c.rs", "anyone's file summary");

        let s1 = n.for_session(Some("s1"));
        assert_eq!(s1.files.len(), 2);
        assert_eq!(s1.files[0].path, "a.rs");
        assert_eq!(s1.files[0].summary, "s1 summary");
        assert!(s1.files[0].session_summaries.is_empty());
        assert_eq!(s1.files[1].path, "c.rs");
        assert_eq!(s1.files[1].summary, "anyone's file summary");

        let s3 = n.for_session(Some("s3"));
        assert_eq!(s3.files.len(), 1);
        assert_eq!(s3.files[0].path, "c.rs");

        // tag_session moves unsessioned file summaries under that session too.
        let mut batch = parse(r#"{"files":[{"path":"d.rs","summary":"batch file"}]}"#).unwrap();
        batch.tag_session("s1");
        assert!(batch.files[0].summary.is_empty());
        assert_eq!(
            batch.files[0]
                .session_summaries
                .get("s1")
                .map(String::as_str),
            Some("batch file")
        );

        // Session-scoped forget drops only matching/unsessioned file summaries.
        n.forget_for(&["a.rs", "c.rs"], Some("s1"));
        assert_eq!(n.files.len(), 2);
        assert_eq!(n.files[0].path, "a.rs");
        assert!(!n.files[0].session_summaries.contains_key("s1"));
        assert_eq!(
            n.files[0].session_summaries.get("s2").map(String::as_str),
            Some("s2 summary")
        );
        assert_eq!(n.files[1].path, "b.rs");

        // Dropping a.rs unscoped leaves b.rs and s2's repo summary intact.
        n.forget_for(&["a.rs"], None);
        assert_eq!(n.files.len(), 1);
        assert_eq!(n.files[0].path, "b.rs");
        assert_eq!(
            n.session_summaries.get("s2").map(String::as_str),
            Some("s2 repo summary")
        );

        n.forget_for(&["b.rs"], None);
        assert!(n.is_empty());
    }

    #[test]
    fn parse_coalesces_duplicate_normalized_file_paths() {
        let sidecar = r#"{
            "files": [
                {"path": "./src/a.rs", "summary": "first summary", "annotations": [{"summary": "one"}]},
                {"path": "src\\a.rs", "annotations": [{"summary": "two"}, {"summary": "one"}]}
            ]
        }"#;
        let nf = parse(sidecar).unwrap();
        assert_eq!(nf.files.len(), 1);
        assert_eq!(nf.files[0].path, "src/a.rs");
        assert_eq!(nf.files[0].summary, "first summary");
        assert_eq!(nf.files[0].annotations.len(), 2);
        assert_eq!(nf.files[0].annotations[0].summary, "one");
        assert_eq!(nf.files[0].annotations[1].summary, "two");

        // Bare array format coalesces identically, and duplicate empty paths still fail validation.
        let arr = parse(
            r#"[
                {"path": "./src/b.rs", "annotations": [{"summary": "x"}]},
                {"path": "src/b.rs", "summary": "second summary", "annotations": [{"summary": "y"}]}
            ]"#,
        )
        .unwrap();
        assert_eq!(arr.files.len(), 1);
        assert_eq!(arr.files[0].summary, "second summary");
        assert_eq!(arr.files[0].annotations.len(), 2);

        assert!(
            parse(r#"{"files":[{"path":"./","annotations":[{"summary":"x"}]},{"path":"","annotations":[{"summary":"y"}]}]}"#)
                .is_err()
        );
    }

    #[test]
    fn validate_rejects_hunk_zero_for_notes_and_tour_steps() {
        assert!(
            parse(r#"{"files":[{"path":"a.rs","annotations":[{"hunk":0,"summary":"bad"}]}]}"#)
                .is_err()
        );
        assert!(parse(r#"{"comments":[{"filePath":"a.rs","hunk":0,"summary":"bad"}]}"#).is_err());
        assert!(parse(r#"{"tour":[{"path":"a.rs","title":"bad","hunk":0}]}"#).is_err());

        assert!(
            parse(r#"{"files":[{"path":"a.rs","annotations":[{"hunk":1,"summary":"ok"}]}]}"#)
                .is_ok()
        );
        assert!(parse(r#"{"tour":[{"path":"a.rs","title":"ok","hunk":1}]}"#).is_ok());
    }
}
