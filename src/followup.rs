// SPDX-License-Identifier: GPL-3.0-or-later
//! What the reviewer asked for last time, carried to the next review of the same
//! session: each rejection, comment and question is shown again over the hunk that
//! answers it, and the ones whose file the agent never touched again are listed as
//! not addressed.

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

/// One thing the reviewer asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    /// The file it's about; empty for the general message.
    #[serde(default)]
    pub path: String,
    pub kind: AskKind,
    pub note: String,
    /// Where in the file, as a 1-based line of the agent's version at the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

fn hunk_line(h: &Hunk) -> usize {
    h.new.start.max(h.ctx_new.start) + 1
}

/// What a submitted review asked the agent to do.
pub fn collect(files: &[FileDiff], general: &str) -> Vec<Asked> {
    let mut out = Vec::new();
    let general = general.trim();
    if !general.is_empty() {
        out.push(Asked {
            path: String::new(),
            kind: AskKind::General,
            note: general.to_owned(),
            line: None,
        });
    }
    for f in files {
        if let Some(n) = f.file_note() {
            out.push(Asked {
                path: f.path.clone(),
                kind: if f.file_mode == Some(Decision::Reject) {
                    AskKind::Reject
                } else {
                    AskKind::File
                },
                note: n.to_owned(),
                line: None,
            });
        }
        let file_reject = f.file_mode == Some(Decision::Reject) && f.file_note().is_some();
        for h in &f.hunks {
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
                out.push(Asked {
                    path: f.path.clone(),
                    kind,
                    note: if note.is_empty() {
                        if line_reject {
                            "rejected selected lines".into()
                        } else {
                            "(no reason given)".into()
                        }
                    } else {
                        note.to_owned()
                    },
                    line: first_rej_line.or_else(|| Some(hunk_line(h))),
                });
            }
            for s in &h.suggestions {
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
                out.push(Asked {
                    path: f.path.clone(),
                    kind: AskKind::Suggest,
                    note: format!("{scope}: {}", s.edited.trim()),
                    line,
                });
            }
            for c in h.written_comments() {
                let span = h.lines.get(c.first..=c.last).unwrap_or_default();
                let line = span
                    .iter()
                    .rev()
                    .find_map(|l| l.new_no)
                    .or_else(|| span.iter().find_map(|l| l.old_no));
                out.push(Asked {
                    path: f.path.clone(),
                    kind: if h.decision == Decision::Ask && !line_reject {
                        AskKind::Ask
                    } else {
                        AskKind::Comment
                    },
                    note: format!("{}: {}", h.lines_label(c.first, c.last), c.text.trim()),
                    line,
                });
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
    /// Items whose file wasn't changed again, though it was meant to be.
    pub unaddressed: Vec<usize>,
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
/// nearest its line.
pub fn link(prior: &[Asked], files: &[FileDiff]) -> Linked {
    let mut l = Linked {
        by_file: vec![Vec::new(); files.len()],
        unaddressed: Vec::new(),
    };
    for (i, a) in prior.iter().enumerate() {
        if a.kind == AskKind::General {
            continue;
        }
        let Some(fi) = files
            .iter()
            .position(|f| f.path == a.path || f.old_path.as_deref() == Some(&a.path))
        else {
            if a.kind.expects_change() {
                l.unaddressed.push(i);
            }
            continue;
        };
        let f = &files[fi];
        let hunk = a.line.and_then(|line| {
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
        // Before the fix, 6 + 1 - 5 = 2 beat 7 - 6 = 1 and linked to hunk 1 instead of hunk 0.
        let asked = vec![Asked {
            path: "a.txt".into(),
            kind: AskKind::Comment,
            note: "check here".into(),
            line: Some(7),
        }];
        let linked = link(&asked, &[f]);
        assert_eq!(linked.on_hunk(0, 0).collect::<Vec<_>>(), [0]);
        assert!(linked.on_hunk(0, 1).next().is_none());
    }
}
