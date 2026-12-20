// SPDX-License-Identifier: GPL-3.0-or-later
//! What the reviewer asked for last time, carried to the next review of the same
//! session: each rejection, comment and question is shown again over the hunk that
//! answers it, and the ones whose file the agent never touched again are listed as
//! not addressed.
//!
//! In a session, each item gets an id (`F3`) that the feedback message shows next
//! to it. The agent can record what it did about an item with `approbo resolve`,
//! and the next review shows that under the item: fixed, answered, or declined
//! with a reason.
//!
//! Whether an item was addressed is judged by its file, not by which files a
//! review shows: when a session's review is submitted, each item records what its
//! file held on disk ([`Seen`]), and an item that asked for a change is not
//! addressed while the file still holds exactly that. A rejected change the agent
//! reverted is addressed even though its file drops out of the review; a rejected
//! hunk it never touched isn't, whether or not the review shows the file. An item
//! the agent says it fixed is judged the same way.

use crate::diff::{Decision, FileDiff, Hunk};
use serde::{Deserialize, Serialize};

/// What kind of feedback the last review gave on a hunk or file.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskKind {
    Reject,
    Comment,
    /// An edited hunk, from a review made when the reviewer could still edit.
    Edit,
    Ask,
    /// A suggested edit attached to a hunk or line range.
    Suggest,
    /// A note on the whole file.
    File,
    /// The general message.
    General,
}

impl AskKind {
    /// How the earlier feedback is introduced: "You rejected: ...".
    pub fn label(self) -> &'static str {
        match self {
            AskKind::Reject => "You rejected",
            AskKind::Comment => "You commented",
            AskKind::Edit => "You edited",
            AskKind::Suggest => "You suggested an edit",
            AskKind::Ask => "You asked",
            AskKind::File => "About the file",
            AskKind::General => "You said",
        }
    }

    /// The agent was meant to change the code for it, so leaving its file alone
    /// means it wasn't addressed. (A question only needs an answer.)
    pub fn expects_change(self) -> bool {
        matches!(
            self,
            AskKind::Reject | AskKind::Comment | AskKind::Suggest | AskKind::File
        )
    }
}

/// What the agent says it did about an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolutionKind {
    /// It changed the code as asked.
    Fixed,
    /// It answered a question.
    Answered,
    /// It didn't do what was asked, and says why.
    Declined,
}

impl ResolutionKind {
    /// How the review introduces the agent's reply: "Agent fixed it: ...".
    pub fn label(self) -> &'static str {
        match self {
            ResolutionKind::Fixed => "Agent fixed it",
            ResolutionKind::Answered => "Agent answered",
            ResolutionKind::Declined => "Agent declined",
        }
    }

    /// The word `approbo feedback` prints for it.
    pub fn word(self) -> &'static str {
        match self {
            ResolutionKind::Fixed => "fixed",
            ResolutionKind::Answered => "answered",
            ResolutionKind::Declined => "declined",
        }
    }
}

/// The agent's reply to one item, recorded with `approbo resolve`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resolution {
    pub kind: ResolutionKind,
    pub text: String,
    /// Where the fix is, when it's not where the item was: a file, and a 1-based
    /// line of the agent's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

/// Which part of a submitted review an item came from, so the feedback message can
/// show its id where it shows the item. Only known while the review is submitted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    General,
    /// The note on file `fi` as a whole.
    File(usize),
    /// Hunk `hi` of file `fi`: its decision and note.
    Hunk(usize, usize),
    /// Suggested edit `si` (its index in the hunk's `suggestions`).
    Suggest(usize, usize, usize),
    /// Line comment `ci` (its index among the hunk's written comments).
    Comment(usize, usize, usize),
}

/// What an item's file held on disk when the review was submitted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// The file's absolute path.
    pub key: String,
    /// [`fingerprint`] of its bytes, `None` when it didn't exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<u64>,
}

/// A stable hash of a file's bytes (64-bit FNV-1a): the same across runs and
/// versions of approbo, so it can be saved and compared later.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// What `path` holds now, as [`Seen::hash`] records it.
pub fn fingerprint_file(path: &std::path::Path) -> Option<u64> {
    std::fs::read(path).ok().map(|b| fingerprint(&b))
}

/// One thing the reviewer asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    /// Its id within the session (shown as `F3`), or 0 outside a session.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub id: u32,
    /// The file it's about; empty for the general message.
    #[serde(default)]
    pub path: String,
    pub kind: AskKind,
    pub note: String,
    /// Where in the file, as a 1-based line of the agent's version at the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// What the agent says it did about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// What its file held when the review was submitted, for a session's review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Seen>,
    /// Whether the file changed since: filled in when the next review loads the
    /// item ([`Asked::mark_changed`]). Unknown for an item with no `seen`, which is
    /// then judged by whether its file is in the review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(skip)]
    pub origin: Option<Origin>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Asked {
    /// An item with no id or reply yet.
    pub fn new(path: impl Into<String>, kind: AskKind, note: impl Into<String>) -> Asked {
        Asked {
            id: 0,
            path: path.into(),
            kind,
            note: note.into(),
            line: None,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
        }
    }

    /// Record whether the item's file changed since the review was submitted.
    pub fn mark_changed(&mut self) {
        if let Some(seen) = &self.seen {
            self.changed = Some(fingerprint_file(std::path::Path::new(&seen.key)) != seen.hash);
        }
    }

    /// `F3`, or nothing without an id.
    pub fn tag(&self) -> Option<String> {
        (self.id > 0).then(|| tag(self.id))
    }

    /// "You rejected: keep lowercase", with the id in front when there is one.
    pub fn text(&self) -> String {
        match self.tag() {
            Some(t) => format!("{t} {}: {}", self.kind.label(), self.note),
            None => format!("{}: {}", self.kind.label(), self.note),
        }
    }

    /// The agent's reply, as the review shows it under the item.
    pub fn reply(&self) -> Option<(String, &str)> {
        let r = self.resolution.as_ref()?;
        Some((r.kind.label().to_owned(), r.text.as_str()))
    }

    /// The agent says it fixed this.
    pub fn says_fixed(&self) -> bool {
        self.resolution
            .as_ref()
            .is_some_and(|r| r.kind == ResolutionKind::Fixed)
    }
}

/// `F3`: how ids are written in the message and on the command line.
pub fn tag(id: u32) -> String {
    format!("F{id}")
}

/// The id in `F3` (or `3`).
pub fn parse_tag(s: &str) -> Option<u32> {
    let s = s.trim();
    let n = s
        .strip_prefix('F')
        .or_else(|| s.strip_prefix('f'))
        .unwrap_or(s);
    n.parse().ok().filter(|&n| n > 0)
}

/// Give `asked` ids from `next` on, in order. Returns the next free id. Nothing is
/// numbered when `next` is 0, outside a session.
pub fn number(asked: &mut [Asked], next: u32) -> u32 {
    if next == 0 {
        return 0;
    }
    let mut n = next;
    for a in asked {
        a.id = n;
        n += 1;
    }
    n
}

/// The id of the item that came from `origin`.
pub fn id_of(asked: &[Asked], origin: Origin) -> Option<u32> {
    asked
        .iter()
        .find(|a| a.origin == Some(origin))
        .map(|a| a.id)
        .filter(|&id| id > 0)
}

fn hunk_line(h: &Hunk) -> usize {
    h.new.start.max(h.ctx_new.start) + 1
}

/// What a submitted review asked the agent to do.
pub fn collect(files: &[FileDiff], general: &str) -> Vec<Asked> {
    let mut out = Vec::new();
    let general = general.trim();
    if !general.is_empty() {
        let mut a = Asked::new("", AskKind::General, general);
        a.origin = Some(Origin::General);
        out.push(a);
    }
    for (fi, f) in files.iter().enumerate() {
        if let Some(n) = f.file_note() {
            let kind = if f.file_mode == Some(Decision::Reject) {
                AskKind::Reject
            } else {
                AskKind::File
            };
            let mut a = Asked::new(f.path.clone(), kind, n);
            a.origin = Some(Origin::File(fi));
            out.push(a);
        }
        let file_reject = f.file_mode == Some(Decision::Reject) && f.file_note().is_some();
        for (hi, h) in f.hunks.iter().enumerate() {
            let line_reject = h.decision != Decision::Reject && h.any_line_rejected();
            let note = h.note.trim();
            let kind = match h.decision {
                Decision::Reject if file_reject && note.is_empty() => None,
                Decision::Reject => Some(AskKind::Reject),
                _ if line_reject => Some(AskKind::Reject),
                Decision::Comment if !note.is_empty() => Some(AskKind::Comment),
                Decision::Ask => Some(AskKind::Ask),
                _ => None,
            };
            if let Some(kind) = kind
                && !(!line_reject
                    && matches!(kind, AskKind::Reject | AskKind::Ask)
                    && note.is_empty()
                    && (h.written_comments().next().is_some() || h.has_suggestions()))
            {
                let first_rej_line = if line_reject {
                    h.lines
                        .iter()
                        .find(|l| l.decision == Some(Decision::Reject))
                        .and_then(|l| l.new_no.or(l.old_no))
                } else {
                    None
                };
                let note = if note.is_empty() {
                    if line_reject {
                        "rejected selected lines"
                    } else {
                        "(no reason given)"
                    }
                } else {
                    note
                };
                let mut a = Asked::new(f.path.clone(), kind, note);
                a.line = first_rej_line.or_else(|| Some(hunk_line(h)));
                a.origin = Some(Origin::Hunk(fi, hi));
                out.push(a);
            }
            for (si, s) in h.suggestions.iter().enumerate() {
                let diff = crate::diff::format_suggested_diff(h, s);
                if diff.is_empty() {
                    continue;
                }
                let span = match s.range {
                    Some((first, last)) => h
                        .lines
                        .get(first..=last.min(h.lines.len().saturating_sub(1)))
                        .unwrap_or_default(),
                    None => h.lines.as_slice(),
                };
                let line = span
                    .iter()
                    .find_map(|l| l.new_no)
                    .or_else(|| span.iter().find_map(|l| l.old_no))
                    .or_else(|| Some(hunk_line(h)));
                let scope = match s.range {
                    Some((first, last)) => h.lines_label(first, last),
                    None => h.header.clone(),
                };
                let mut a = Asked::new(
                    f.path.clone(),
                    AskKind::Suggest,
                    format!("{scope}: {}", s.edited.trim()),
                );
                a.line = line;
                a.origin = Some(Origin::Suggest(fi, hi, si));
                out.push(a);
            }
            for (ci, c) in h.written_comments().enumerate() {
                let span = h.lines.get(c.first..=c.last).unwrap_or_default();
                let line = span
                    .iter()
                    .rev()
                    .find_map(|l| l.new_no)
                    .or_else(|| span.iter().find_map(|l| l.old_no));
                let kind = if h.decision == Decision::Ask && !line_reject {
                    AskKind::Ask
                } else {
                    AskKind::Comment
                };
                let mut a = Asked::new(
                    f.path.clone(),
                    kind,
                    format!("{}: {}", h.lines_label(c.first, c.last), c.text.trim()),
                );
                a.line = line;
                a.origin = Some(Origin::Comment(fi, hi, ci));
                out.push(a);
            }
        }
    }
    out
}

/// Where each earlier item lands in a new review.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Linked {
    /// Per file of the review: (hunk, item index). The hunk is `None` for a note
    /// about the whole file.
    pub by_file: Vec<Vec<(Option<usize>, usize)>>,
    /// Items whose file wasn't changed again, though it was meant to be. That
    /// includes items the agent says it fixed: their file says otherwise.
    pub unaddressed: Vec<usize>,
    /// Items about files that aren't in this review that the agent answered or
    /// declined: their reply has nowhere else to show.
    pub replied: Vec<usize>,
}

impl Linked {
    /// The items shown over hunk `hi` of file `fi`.
    pub fn on_hunk(&self, fi: usize, hi: usize) -> impl Iterator<Item = usize> + '_ {
        self.by_file
            .get(fi)
            .into_iter()
            .flatten()
            .filter(move |(h, _)| *h == Some(hi))
            .map(|(_, i)| *i)
    }

    /// The items about file `fi` as a whole.
    pub fn on_file(&self, fi: usize) -> impl Iterator<Item = usize> + '_ {
        self.by_file
            .get(fi)
            .into_iter()
            .flatten()
            .filter(|(h, _)| h.is_none())
            .map(|(_, i)| *i)
    }
}

/// Place `prior` over the hunks of `files`: each item goes to the hunk at or
/// nearest its line, or where the agent says it fixed it.
pub fn link(prior: &[Asked], files: &[FileDiff]) -> Linked {
    let mut l = Linked {
        by_file: vec![Vec::new(); files.len()],
        unaddressed: Vec::new(),
        replied: Vec::new(),
    };
    let find = |path: &str| {
        files
            .iter()
            .position(|f| f.path == path || f.old_path.as_deref() == Some(path))
    };
    for (i, a) in prior.iter().enumerate() {
        if a.kind == AskKind::General {
            continue;
        }
        // Where the agent says the fix is, if that file is in the review.
        let moved = a.resolution.as_ref().and_then(|r| {
            let fi = find(r.path.as_deref()?)?;
            Some((fi, r.line))
        });
        let placed = moved.or_else(|| find(&a.path).map(|fi| (fi, a.line)));
        // Unchanged since the review: known from the file itself when the item
        // recorded it; otherwise only a file left out of this review counts.
        let unchanged = a.changed.map_or(placed.is_none(), |c| !c);
        let replied = a
            .resolution
            .as_ref()
            .is_some_and(|r| r.kind != ResolutionKind::Fixed);
        if a.kind.expects_change() && unchanged && !replied {
            l.unaddressed.push(i);
        }
        let Some((fi, line)) = placed else {
            if replied {
                l.replied.push(i);
            }
            continue;
        };
        let f = &files[fi];
        let hunk = line.and_then(|line| {
            let at = line.saturating_sub(1);
            f.hunks
                .iter()
                .enumerate()
                .min_by_key(|(_, h)| {
                    if h.ctx_new.contains(&at) || h.ctx_new.start == at {
                        0
                    } else if at < h.ctx_new.start {
                        h.ctx_new.start - at
                    } else {
                        at.saturating_sub(h.ctx_new.end.saturating_sub(1).max(h.ctx_new.start))
                    }
                })
                .map(|(hi, _)| hi)
        });
        l.by_file[fi].push((hunk, i));
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::LineComment;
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
            old_mode: None,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        }
    }

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";

    #[test]
    fn collects_and_links_feedback() {
        let mut a = file("a.txt", OLD, NEW);
        a.hunks[1].decision = Decision::Reject;
        a.hunks[1].note = "keep lowercase".into();
        a.hunks[0].decision = Decision::Ask;
        a.hunks[0].note = "why B?".into();
        a.hunks[0].comments.push(LineComment {
            first: 1,
            last: 1,
            text: "".into(),
        });
        let mut b = file("b.txt", "x\n", "y\n");
        b.hunks[0].decision = Decision::Comment;
        b.hunks[0].note = "rename y".into();
        let asked = collect(&[a, b], " thanks ");
        let kinds: Vec<AskKind> = asked.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [
                AskKind::General,
                AskKind::Ask,
                AskKind::Reject,
                AskKind::Comment
            ]
        );
        assert_eq!(asked[2].line, Some(12));

        // Next round: the agent changed a.txt again near line 12, left b.txt alone.
        let next = file("a.txt", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n", OLD);
        let l = link(&asked, std::slice::from_ref(&next));
        assert_eq!(l.on_hunk(0, 0).collect::<Vec<_>>(), [1, 2]);
        // b.txt's comment wasn't addressed; the general note is never "unaddressed".
        assert_eq!(l.unaddressed, [3]);
    }

    #[test]
    fn collects_suggested_edits_and_line_rejections() {
        let mut f = file("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n");
        let h = &mut f.hunks[0];
        h.lines[1].decision = Some(Decision::Reject);
        h.suggestions.push(crate::diff::SuggestedEdit {
            range: None,
            original: "a\nB\nc\nd\ne".into(),
            edited: "a\nB2\nc\nd\ne".into(),
        });
        let asked = collect(&[f], "");
        assert!(asked.iter().any(|a| a.kind == AskKind::Suggest));
        assert!(AskKind::Suggest.expects_change());
    }

    #[test]
    fn ask_with_line_comment_and_empty_hunk_note_omits_no_reason_given() {
        let mut f = file("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n");
        let h = &mut f.hunks[0];
        h.decision = Decision::Ask;
        h.comments.push(LineComment {
            first: 1,
            last: 1,
            text: "why uppercase?".into(),
        });
        let asked = collect(&[f], "");
        assert_eq!(asked.len(), 1, "unexpected items: {asked:?}");
        assert_eq!(asked[0].kind, AskKind::Ask);
        assert!(asked[0].note.contains("why uppercase?"));
        assert!(!asked[0].note.contains("(no reason given)"));

        // Without any line comment or suggestion, Ask still records "(no reason given)".
        let mut bare = file("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n");
        bare.hunks[0].decision = Decision::Ask;
        let asked_bare = collect(&[bare], "");
        assert_eq!(asked_bare.len(), 1);
        assert_eq!(asked_bare[0].kind, AskKind::Ask);
        assert_eq!(asked_bare[0].note, "(no reason given)");
    }

    #[test]
    fn line_rejection_is_not_dropped_with_comment_or_suggestion() {
        let mut f = file("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n");
        let h = &mut f.hunks[0];
        h.lines[1].decision = Some(Decision::Reject);
        h.comments.push(LineComment {
            first: 1,
            last: 1,
            text: "use lowercase".into(),
        });
        h.suggestions.push(crate::diff::SuggestedEdit {
            range: None,
            original: "a\nB\nc\nd\ne".into(),
            edited: "a\nB2\nc\nd\ne".into(),
        });
        let asked = collect(&[f], "");
        let kinds: Vec<AskKind> = asked.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [AskKind::Reject, AskKind::Suggest, AskKind::Comment],
            "line rejection must not be suppressed: {asked:?}"
        );
        assert_eq!(asked[0].note, "rejected selected lines");
    }

    #[test]
    fn line_rejection_on_ask_hunk_does_not_classify_comment_as_ask() {
        let mut f = file("a.txt", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n");
        let h = &mut f.hunks[0];
        h.decision = Decision::Ask;
        h.lines[1].decision = Some(Decision::Reject);
        h.comments.push(LineComment {
            first: 1,
            last: 1,
            text: "fix this line".into(),
        });
        let asked = collect(&[f], "");
        let kinds: Vec<AskKind> = asked.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [AskKind::Reject, AskKind::Comment],
            "comment on line-rejected Ask hunk must be Comment, not Ask: {asked:?}"
        );
        assert!(asked.iter().all(|a| a.kind.expects_change()));
    }

    #[test]
    fn link_treats_empty_ctx_new_symmetrically() {
        let mut f = file("a.txt", "a\n", "a\n");
        f.hunks = vec![
            Hunk {
                header: "@@ -6,1 +5,0 @@".into(),
                old: 5..6,
                new: 5..5,
                ctx_old: 5..6,
                ctx_new: 5..5,
                lines: Vec::new(),
                decision: crate::diff::Decision::Pending,
                note: String::new(),
                comments: Vec::new(),
                suggestions: Vec::new(),
                mechanical: None,
            },
            Hunk {
                header: "@@ -8,1 +8,1 @@".into(),
                old: 7..8,
                new: 7..8,
                ctx_old: 7..8,
                ctx_new: 7..8,
                lines: Vec::new(),
                decision: crate::diff::Decision::Pending,
                note: String::new(),
                comments: Vec::new(),
                suggestions: Vec::new(),
                mechanical: None,
            },
        ];
        // Line 7 (0-based at = 6) is 1 line after empty ctx_new 5..5 and 1 line before 7..8.
        let asked = vec![Asked {
            id: 0,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
            path: "a.txt".into(),
            kind: AskKind::Comment,
            note: "check here".into(),
            line: Some(7),
        }];
        let linked = link(&asked, &[f]);
        assert_eq!(linked.on_hunk(0, 0).collect::<Vec<_>>(), [0]);
        assert!(linked.on_hunk(0, 1).next().is_none());
    }

    fn resolved(kind: ResolutionKind, text: &str) -> Option<Resolution> {
        Some(Resolution {
            kind,
            text: text.into(),
            path: None,
            line: None,
        })
    }

    #[test]
    fn numbers_items_and_finds_them_by_origin() {
        let mut a = file("a.txt", OLD, NEW);
        a.hunks[1].decision = Decision::Reject;
        a.hunks[1].note = "keep lowercase".into();
        let mut asked = collect(&[a], "thanks");
        assert_eq!(number(&mut asked, 7), 9);
        assert_eq!(id_of(&asked, Origin::General), Some(7));
        assert_eq!(id_of(&asked, Origin::Hunk(0, 1)), Some(8));
        assert_eq!(id_of(&asked, Origin::Hunk(0, 0)), None);
        assert_eq!(asked[1].text(), "F8 You rejected: keep lowercase");

        // Outside a session nothing is numbered, and nothing shows an id.
        let mut plain = collect(&[], "thanks");
        assert_eq!(number(&mut plain, 0), 0);
        assert_eq!(plain[0].text(), "You said: thanks");
        assert_eq!(id_of(&plain, Origin::General), None);

        assert_eq!(parse_tag("F12"), Some(12));
        assert_eq!(parse_tag(" f3 "), Some(3));
        assert_eq!(parse_tag("4"), Some(4));
        assert_eq!(parse_tag("F0"), None);
        assert_eq!(parse_tag("Fx"), None);
    }

    #[test]
    fn items_saved_before_ids_still_load() {
        let a: Asked =
            serde_json::from_str(r#"{"path":"a.rs","kind":"reject","note":"no","line":3}"#)
                .unwrap();
        assert_eq!((a.id, a.tag(), a.resolution), (0, None, None));
        // And items without ids or replies are written as they were.
        let back = serde_json::to_string(&Asked::new("a.rs", AskKind::Reject, "no")).unwrap();
        assert!(
            !back.contains("id") && !back.contains("resolution"),
            "{back}"
        );
    }

    #[test]
    fn links_by_what_the_agent_says_it_did() {
        let next = file("a.txt", OLD, NEW);
        let mut fixed_elsewhere = Asked::new("gone.txt", AskKind::Reject, "no");
        fixed_elsewhere.resolution = Some(Resolution {
            kind: ResolutionKind::Fixed,
            text: "did it in a.txt".into(),
            path: Some("a.txt".into()),
            line: Some(12),
        });
        let mut fixed_untouched = Asked::new("b.txt", AskKind::Comment, "rename");
        fixed_untouched.resolution = resolved(ResolutionKind::Fixed, "renamed");
        let mut declined = Asked::new("b.txt", AskKind::Comment, "rename");
        declined.resolution = resolved(ResolutionKind::Declined, "public API");
        let mut answered = Asked::new("b.txt", AskKind::Ask, "why?");
        answered.resolution = resolved(ResolutionKind::Answered, "because");
        let unanswered = Asked::new("b.txt", AskKind::Ask, "why?");
        let mut general = Asked::new("", AskKind::General, "thanks");
        general.resolution = resolved(ResolutionKind::Answered, "welcome");
        let prior = [
            fixed_elsewhere,
            fixed_untouched,
            declined,
            answered,
            unanswered,
            general,
        ];
        let l = link(&prior, std::slice::from_ref(&next));
        // The fix the agent pointed at lands on the hunk at that line.
        assert_eq!(l.on_hunk(0, 1).collect::<Vec<_>>(), [0]);
        // A claimed fix in a file it never touched again is still not addressed.
        assert_eq!(l.unaddressed, [1]);
        assert!(prior[1].says_fixed());
        // Declined and answered items have nowhere else to show their reply. An
        // unanswered question about an untouched file, and the general message,
        // aren't listed here.
        assert_eq!(l.replied, [2, 3]);
        assert_eq!(
            prior[2].reply(),
            Some(("Agent declined".to_owned(), "public API"))
        );
    }

    #[test]
    fn not_addressed_follows_the_file_not_the_review() {
        let dir = crate::testutil::temp_dir("followup-seen");
        let path = dir.join("a.txt");
        std::fs::write(&path, "a2\n").unwrap();
        let mut a = Asked::new("a.txt", AskKind::Reject, "undo");
        a.seen = Some(Seen {
            key: path.to_string_lossy().into_owned(),
            hash: fingerprint_file(&path),
        });
        let in_review = file("a.txt", "a\n", "a2\n");

        // Untouched: not addressed, even with the file in the review.
        a.mark_changed();
        assert_eq!(a.changed, Some(false));
        let l = link(std::slice::from_ref(&a), std::slice::from_ref(&in_review));
        assert_eq!(l.unaddressed, [0]);
        assert_eq!(l.on_file(0).count(), 1, "still placed on its file");

        // Reverted: the file leaves the review, and the item was addressed.
        std::fs::write(&path, "a\n").unwrap();
        a.mark_changed();
        assert_eq!(a.changed, Some(true));
        assert!(link(std::slice::from_ref(&a), &[]).unaddressed.is_empty());

        // Deleted counts as a change too; an item with no record falls back to
        // whether its file is in the review.
        std::fs::remove_file(&path).unwrap();
        a.mark_changed();
        assert_eq!(a.changed, Some(true));
        let old = Asked::new("a.txt", AskKind::Reject, "undo");
        assert_eq!(link(std::slice::from_ref(&old), &[]).unaddressed, [0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
