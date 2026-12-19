// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo note` and `approbo notes`: the agent explains its changes to the
//! reviewer, and either side reads what the other wrote.

use crate::notes::{self, Note, NoteFile};
use crate::{draft, git};
use clap::{Args, Subcommand, ValueEnum, ValueHint};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// Options for `approbo note`.
#[derive(Args, Debug)]
#[command(
    about = "Explain a change to the reviewer, next to the hunk it's about",
    after_long_help = "\
To answer a question from the reviewer's last review, write the answer as a note on
the same lines: it shows right under the question in the next review.

Notes are kept in .git/approbo/notes.json until a review that shows them is
submitted. `approbo notes` lists them.

Inside an agent session (or with APPROBO_SESSION set), each note, tour step and
summary is filed under that session, and only its review shows them, so
parallel sessions in one repository don't see each other's notes."
)]
pub struct NoteArgs {
    /// Reason shown after the summary
    #[arg(long, visible_alias = "rationale", value_name = "TEXT")]
    pub why: Option<String>,
    /// Author name (defaults to $APPROBO_AUTHOR, or Claude inside Claude Code)
    #[arg(long, value_name = "NAME")]
    pub author: Option<String>,
    /// Confidence level
    #[arg(long, value_enum)]
    pub confidence: Option<Confidence>,
    /// Attach the note to hunk N (starting at 1)
    #[arg(long, value_name = "N", conflicts_with = "old")]
    pub hunk: Option<std::num::NonZeroUsize>,
    /// Line numbers refer to the old (removed) version of the file
    #[arg(long)]
    pub old: bool,
    /// Set the overall summary of the change (shown in the turn panel)
    #[arg(long, conflicts_with_all = ["stdin", "file", "tour", "why", "confidence", "hunk", "old"])]
    pub summary: bool,
    /// Set the summary for a single file (shown at the top of its card)
    #[arg(long, conflicts_with_all = ["stdin", "summary", "tour", "why", "confidence", "hunk", "old"])]
    pub file: bool,
    /// Add an ordered walkthrough step for a guided tour (`PATH[:LINE[-END]] "title"`)
    #[arg(long, conflicts_with_all = ["summary", "file", "confidence", "old"])]
    pub tour: bool,
    /// Read a JSON batch of notes (or with `--tour`, JSON or `PATH | title | why` lines) from stdin
    #[arg(long, conflicts_with_all = ["summary", "file", "why", "confidence", "hunk", "old", "pos"])]
    pub stdin: bool,
    /// Target (`PATH[:LINE[-END]]`) followed by the note summary
    #[arg(value_name = "ARGS")]
    pub pos: Vec<String>,
}

/// Options for `approbo notes`.
#[derive(Args, Debug)]
#[command(
    about = "List or clear notes from the agent or reviewer",
    args_conflicts_with_subcommands = true
)]
pub struct NotesArgs {
    /// Output as JSON
    #[arg(long)]
    pub json: bool,
    /// Show the reviewer's unsubmitted decisions and notes
    #[arg(long)]
    pub reviewer: bool,
    #[command(subcommand)]
    pub cmd: Option<NotesCommand>,
}

#[derive(Subcommand, Debug)]
pub enum NotesCommand {
    /// Remove agent notes (all, or only those about the given paths)
    Clear {
        /// Only clear notes for these paths
        #[arg(value_name = "PATH", value_hint = ValueHint::AnyPath)]
        paths: Vec<String>,
    },
}

fn repo_here() -> Result<(PathBuf, PathBuf), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let repo = git::toplevel(&cwd).ok_or("not inside a git repository")?;
    let repo = std::fs::canonicalize(&repo).unwrap_or(repo);
    Ok((repo, cwd))
}

fn default_author() -> String {
    crate::agents::author_here().unwrap_or_default().to_owned()
}

fn fail(e: impl std::fmt::Display) -> ExitCode {
    eprintln!("approbo note: {e}");
    ExitCode::FAILURE
}

/// `approbo note ...`.
pub fn note(args: NoteArgs) -> ExitCode {
    match note_inner(args) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn note_inner(args: NoteArgs) -> Result<String, String> {
    let why = args.why.unwrap_or_default();
    let author = args
        .author
        .or_else(|| std::env::var("APPROBO_AUTHOR").ok())
        .filter(|a| !a.trim().is_empty())
        .unwrap_or_else(default_author);
    let confidence = args
        .confidence
        .and_then(|c| c.to_possible_value())
        .map(|v| v.get_name().to_owned())
        .unwrap_or_default();
    let (repo, cwd) = repo_here()?;
    let session = crate::agents::session_here();
    if args.stdin {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if args.tour {
            let steps = parse_tour_batch(&repo, &cwd, &text)?;
            let n = steps.len();
            notes::update(&repo, |all| {
                for mut step in steps {
                    if step.session.is_empty() {
                        step.session.clone_from(&session);
                    }
                    all.add_tour(step);
                }
            })?;
            return Ok(format!("approbo: added {n} tour step(s)"));
        }
        let batch = parse_note_batch(&text, &author, &session)?;
        let n = batch.count();
        notes::update(&repo, |all| all.merge(batch))?;
        return Ok(format!("approbo: added {n} note(s)"));
    }
    if args.summary {
        let text = args.pos.join(" ");
        if text.trim().is_empty() {
            return Err("--summary needs the summary text".into());
        }
        notes::update(&repo, |n| n.set_summary(&session, &text))?;
        return Ok("approbo: summary saved".into());
    }
    let Some((target, rest)) = args.pos.split_first() else {
        return Err("which file? see `approbo note --help`".into());
    };
    let summary = rest.join(" ");
    if summary.trim().is_empty() {
        return Err("write the note after the file: approbo note PATH:LINE \"why\"".into());
    }
    let (path, lines) = notes::parse_target(&repo, &cwd, target)?;
    if args.file {
        notes::update(&repo, |n| n.set_file_summary(&path, &summary))?;
        return Ok(format!("approbo: summary of {path} saved"));
    }
    if args.tour {
        let step = notes::TourStep {
            title: summary.trim().to_owned(),
            description: why.trim().to_owned(),
            path: path.clone(),
            new_range: lines,
            hunk: if lines.is_some() {
                None
            } else {
                args.hunk.map(std::num::NonZeroUsize::get)
            },
            session: session.clone(),
        };
        let mut num = 0;
        notes::update(&repo, |n| {
            num = n.add_tour(step);
        })?;
        return Ok(format!("approbo: tour step {num} on {path} saved"));
    }
    let note = Note {
        new_range: lines.filter(|_| !args.old),
        old_range: lines.filter(|_| args.old),
        hunk: if lines.is_some() {
            None
        } else {
            args.hunk.map(std::num::NonZeroUsize::get)
        },
        summary: summary.trim().to_owned(),
        rationale: why.trim().to_owned(),
        author,
        confidence,
        session,
    };
    let place = note.place();
    notes::update(&repo, |n| n.add(&path, note))?;
    Ok(if place.is_empty() {
        format!("approbo: note on {path} saved")
    } else {
        format!("approbo: note on {path}, {place}, saved")
    })
}

/// Parse a JSON batch of notes from `approbo note --stdin`, applying default
/// author and session metadata after path normalization and validation.
fn parse_note_batch(text: &str, author: &str, session: &str) -> Result<NoteFile, String> {
    let mut batch = notes::parse(text)?;
    for f in &mut batch.files {
        for n in &mut f.annotations {
            if n.author.is_empty() {
                n.author = author.to_owned();
            }
        }
    }
    batch.tag_session(session);
    Ok(batch)
}

/// Parse a batch of tour steps from stdin: either a JSON array of `TourStep`
/// (or a `NoteFile` JSON with `tour`), or lines of `PATH[:LINE[-END]] | title [| description]`.
fn parse_tour_batch(repo: &Path, cwd: &Path, text: &str) -> Result<Vec<notes::TourStep>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("stdin is empty".into());
    }
    if trimmed.starts_with('[') {
        let mut steps: Vec<notes::TourStep> =
            serde_json::from_str(trimmed).map_err(|e| format!("invalid tour JSON: {e}"))?;
        if steps.is_empty() {
            return Err("tour JSON array is empty".into());
        }
        for s in &mut steps {
            s.path = notes::normalize_batch_path(&s.path);
        }
        let nf = NoteFile {
            tour: steps,
            ..NoteFile::default()
        };
        let validated = notes::parse(&serde_json::to_string(&nf).map_err(|e| e.to_string())?)?;
        return Ok(validated.tour);
    }
    if trimmed.starts_with('{') {
        let batch = notes::parse(trimmed)?;
        if batch.tour.is_empty() {
            return Err("JSON object has no `tour` steps".into());
        }
        return Ok(batch.tour);
    }

    let mut steps = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, '|').map(str::trim);
        let target = parts.next().unwrap_or("");
        let title = parts.next().unwrap_or("");
        let description = parts.next().unwrap_or("");
        if target.is_empty() || title.is_empty() {
            return Err(format!(
                "line {}: expected `PATH[:LINE[-END]] | title [| description]`",
                idx + 1
            ));
        }
        let (path, lines) = notes::parse_target(repo, cwd, target)?;
        steps.push(notes::TourStep {
            title: title.to_owned(),
            description: description.to_owned(),
            path,
            new_range: lines,
            hunk: None,
            session: String::new(),
        });
    }
    if steps.is_empty() {
        return Err("no tour steps found on stdin".into());
    }
    Ok(steps)
}

/// `approbo notes ...`.
pub fn notes(args: NotesArgs) -> ExitCode {
    let (repo, cwd) = match repo_here() {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    if let Some(NotesCommand::Clear { paths: raw_paths }) = args.cmd {
        let mut paths = Vec::new();
        for p in &raw_paths {
            match notes::parse_target(&repo, &cwd, p) {
                Ok((p, _)) => paths.push(p),
                Err(e) => return fail(e),
            }
        }
        let r = notes::update(&repo, |n| {
            if paths.is_empty() {
                *n = NoteFile::default();
            } else {
                n.forget(&paths.iter().map(String::as_str).collect::<Vec<_>>());
            }
        });
        return match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        };
    }
    if args.reviewer {
        return print_reviewer(&repo, args.json);
    }
    let n = notes::load(&repo);
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&n).unwrap_or_else(|_| "{}".into())
        );
        return ExitCode::SUCCESS;
    }
    if n.is_empty() {
        eprintln!("approbo: no notes from the agent");
        return ExitCode::SUCCESS;
    }
    print!("{}", render(&n));
    ExitCode::SUCCESS
}

/// The notes as text.
pub fn render(n: &NoteFile) -> String {
    let mut s = String::new();
    if !n.summary.is_empty() {
        s.push_str(&format!("Summary: {}\n\n", n.summary));
    }
    for (session, summary) in &n.session_summaries {
        let short: String = session.chars().take(8).collect();
        s.push_str(&format!("Summary (session {short}): {summary}\n\n"));
    }
    if !n.tour.is_empty() {
        s.push_str("Tour:\n");
        for (i, step) in n.tour.iter().enumerate() {
            let loc = match (step.new_range, step.hunk) {
                (Some([a, b]), _) if a == b => format!("{}:{a}", step.path),
                (Some([a, b]), _) => format!("{}:{a}-{b}", step.path),
                (None, Some(h)) => format!("{} (hunk {h})", step.path),
                (None, None) => step.path.clone(),
            };
            s.push_str(&format!("  {}. {} [{loc}]\n", i + 1, step.title));
            for l in step.description.lines() {
                s.push_str(&format!("      {l}\n"));
            }
        }
        s.push('\n');
    }
    for f in &n.files {
        s.push_str(&format!("{}\n", f.path));
        if !f.summary.is_empty() {
            s.push_str(&format!("  {}\n", f.summary));
        }
        for a in &f.annotations {
            let place = a.place();
            let place = if place.is_empty() {
                String::new()
            } else {
                format!("[{place}] ")
            };
            s.push_str(&format!("  {place}{}\n", a.headline()));
            for l in a.rationale.lines() {
                s.push_str(&format!("      {l}\n"));
            }
        }
    }
    s
}

fn print_reviewer(repo: &Path, json: bool) -> ExitCode {
    let items = draft::peek(repo);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".into())
        );
        return ExitCode::SUCCESS;
    }
    if items.is_empty() {
        eprintln!("approbo: the reviewer has nothing unsubmitted");
        return ExitCode::SUCCESS;
    }
    for i in &items {
        let place = i.line.map(|l| format!(":{l}")).unwrap_or_default();
        let what = if i.path.is_empty() {
            "general".to_owned()
        } else {
            format!("{}{place}", i.path)
        };
        let note = if i.note.is_empty() {
            String::new()
        } else {
            format!(": {}", i.note)
        };
        println!("{what} [{}]{note}", i.decision);
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tour_batch_tests {
    use super::*;

    #[test]
    fn parses_line_and_json_tour_batches() {
        let repo = crate::testutil::temp_dir("tour-batch");
        let lines = "\
            # comment\n\
            src/a.rs:10-20 | First step | Why it matters\n\
            src/b.rs | Second step\n\
        ";
        let steps = parse_tour_batch(&repo, &repo, lines).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].path, "src/a.rs");
        assert_eq!(steps[0].new_range, Some([10, 20]));
        assert_eq!(steps[0].title, "First step");
        assert_eq!(steps[0].description, "Why it matters");
        assert_eq!(steps[1].path, "src/b.rs");
        assert_eq!(steps[1].new_range, None);

        let json = r#"[{"path":"src/c.rs","title":"From JSON","description":"Fast batch"}]"#;
        let jsteps = parse_tour_batch(&repo, &repo, json).unwrap();
        assert_eq!(jsteps.len(), 1);
        assert_eq!(jsteps[0].path, "src/c.rs");
        assert_eq!(jsteps[0].title, "From JSON");
    }

    #[test]
    fn normalizes_windows_prefixes_and_rejects_empty_paths_after_normalization() {
        let repo = crate::testutil::temp_dir("batch-norm");

        // Windows-style `.\` prefix is stripped in note --stdin batches (files and tour).
        let batch = parse_note_batch(
            r#"{
                "files": [{"path": ".\\src\\main.rs", "annotations": [{"summary": "hi"}]}],
                "tour": [{"path": ".\\src\\lib.rs", "title": "Start"}]
            }"#,
            "Claude",
            "sess1",
        )
        .unwrap();
        assert_eq!(batch.files[0].path, "src/main.rs");
        assert_eq!(batch.tour[0].path, "src/lib.rs");

        // Windows-style `.\` prefix in both JSON array and JSON object tour batches.
        let arr =
            parse_tour_batch(&repo, &repo, r#"[{"path":".\\src\\a.rs","title":"A"}]"#).unwrap();
        assert_eq!(arr[0].path, "src/a.rs");
        let obj = parse_tour_batch(
            &repo,
            &repo,
            r#"{"tour":[{"path":".\\src\\b.rs","title":"B"}]}"#,
        )
        .unwrap();
        assert_eq!(obj[0].path, "src/b.rs");

        // Paths that become empty after stripping `./` or `.\` are rejected.
        assert!(
            parse_note_batch(
                r#"{"files":[{"path":"./","annotations":[{"summary":"hi"}]}]}"#,
                "Claude",
                "",
            )
            .is_err()
        );
        assert!(
            parse_note_batch(
                r#"{"files":[{"path":".\\","annotations":[{"summary":"hi"}]}]}"#,
                "Claude",
                "",
            )
            .is_err()
        );
        assert!(parse_tour_batch(&repo, &repo, r#"{"tour":[{"path":"./","title":"T"}]}"#).is_err());
        assert!(parse_tour_batch(&repo, &repo, r#"[{"path":".\\","title":"T"}]"#).is_err());

        let _ = std::fs::remove_dir_all(&repo);
    }
}
