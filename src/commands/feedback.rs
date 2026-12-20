// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo feedback`, `approbo resolve` and `approbo status`: the agent reads
//! what the reviewer's last review asked for, item by item, records what it did
//! about each one (the next review shows that reply under the item), and checks
//! what the reviewer has approved so far.

use crate::followup::{self, Asked, Resolution, ResolutionKind};
use crate::hook_session::{self, SessionState};
use clap::{ArgGroup, Args};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Options for `approbo feedback`.
#[derive(Args, Debug)]
#[command(
    about = "List what the last review of this session asked for, with each item's id",
    after_long_help = "\
Each item of a session's review has an id, like F3, which the feedback message
shows next to it. Record what you did about one with `approbo resolve`.

The session is the agent session this runs in (or $APPROBO_SESSION). Use
--session outside one."
)]
pub struct FeedbackArgs {
    /// Print the items as JSON
    #[arg(long)]
    pub json: bool,
    /// The session (its id, or a unique prefix)
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
}

/// Options for `approbo resolve`.
#[derive(Args, Debug)]
#[command(
    about = "Record what you did about an item of the last review",
    group(ArgGroup::new("kind").required(true).args(["fixed", "answered", "declined"])),
    after_long_help = "\
The reviewer sees your reply under the item in the next review. An item you say
you fixed in a file you never changed again is still shown as not addressed.

Examples:
  approbo resolve F3 --fixed \"switched the println to tracing::debug\"
  approbo resolve F4 --answered \"it runs once per request, so caching won't help\"
  approbo resolve F5 --declined \"the old name is part of the public API\"
  approbo resolve F6 --fixed \"moved the check to the caller\" --at src/api.rs:42

Resolving an item again replaces the earlier reply."
)]
pub struct ResolveArgs {
    /// The item's id, as the feedback shows it (F3)
    #[arg(value_name = "ID")]
    pub id: String,
    /// You changed the code as asked: what you changed
    #[arg(long, value_name = "TEXT")]
    pub fixed: Option<String>,
    /// You answered the question: the answer
    #[arg(long, value_name = "TEXT")]
    pub answered: Option<String>,
    /// You didn't do it: why not
    #[arg(long, value_name = "TEXT")]
    pub declined: Option<String>,
    /// Where the fix is, when it isn't where the item was (PATH or PATH:LINE)
    #[arg(long, value_name = "PATH[:LINE]")]
    pub at: Option<String>,
    /// The session (its id, or a unique prefix)
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
}

/// Options for `approbo status`.
#[derive(Args, Debug)]
#[command(
    about = "Show what the reviewer approved and which hunks still wait for review",
    after_long_help = "\
Lists, for the session this runs in, every hunk the reviewer hasn't approved yet,
with the items of their last review that land on it (by id, and whether you've
resolved them), the files they approved in full, and items about files you
haven't changed since. Leave approved code as it is.

A review that's open but not submitted yet isn't reflected.

The session is the agent session this runs in (or $APPROBO_SESSION). Use
--session outside one."
)]
pub struct StatusArgs {
    /// Print the status as JSON
    #[arg(long)]
    pub json: bool,
    /// The session (its id, or a unique prefix)
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
}

/// `approbo status`.
pub fn status(args: StatusArgs) -> ExitCode {
    let state = match session(args.session.as_deref()) {
        Ok(s) => s,
        Err(e) => return fail("status", e),
    };
    let Some(s) = crate::status::of_session(&state.id) else {
        return fail("status", format!("no session {}", state.id));
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
    } else {
        print!("{}", crate::status::text(&s));
    }
    ExitCode::SUCCESS
}

/// `approbo feedback`.
pub fn feedback(args: FeedbackArgs) -> ExitCode {
    let state = match session(args.session.as_deref()) {
        Ok(s) => s,
        Err(e) => return fail("feedback", e),
    };
    if args.json {
        let items: Vec<serde_json::Value> = state.asked.iter().map(item_json).collect();
        let out = serde_json::json!({ "session": state.id, "items": items });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        print!("{}", list(&state.asked));
    }
    ExitCode::SUCCESS
}

/// `approbo resolve`.
pub fn resolve(args: ResolveArgs) -> ExitCode {
    match resolve_inner(args) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => fail("resolve", e),
    }
}

fn resolve_inner(args: ResolveArgs) -> Result<String, String> {
    let ask = followup::parse_tag(&args.id)
        .ok_or_else(|| format!("{:?} isn't an item id: they look like F3", args.id))?;
    let (kind, text) = match (args.fixed, args.answered, args.declined) {
        (Some(t), _, _) => (ResolutionKind::Fixed, t),
        (_, Some(t), _) => (ResolutionKind::Answered, t),
        (_, _, Some(t)) => (ResolutionKind::Declined, t),
        _ => return Err("say what you did: --fixed, --answered or --declined".into()),
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(format!("--{} needs some text", kind.word()));
    }
    let state = session(args.session.as_deref())?;
    let (path, line) = match args.at.as_deref() {
        Some(at) => {
            let (path, line) = split_at(at)?;
            (Some(display_path(&state, &path)), line)
        }
        None => (None, None),
    };
    let resolution = Resolution {
        kind,
        text,
        path,
        line,
    };
    let a = hook_session::resolve(&state.id, ask, resolution)?;
    Ok(format!(
        "{} {}: {}",
        a.tag().unwrap_or_default(),
        kind.word(),
        a.note
    ))
}

/// The session to work on: `--session`, else the agent session this runs in.
fn session(flag: Option<&str>) -> Result<SessionState, String> {
    let id = match flag {
        Some(id) => id.trim().to_owned(),
        None => crate::agents::session_here(),
    };
    if id.is_empty() {
        return Err(
            "not inside an agent session: pass --session ID (or set APPROBO_SESSION)".into(),
        );
    }
    hook_session::find(&id)
        .map(|(_, s)| s)
        .ok_or_else(|| format!("no session {id}"))
}

/// The items as `approbo feedback` prints them.
fn list(asked: &[Asked]) -> String {
    if asked.is_empty() {
        return "The last review left nothing to address.\n".into();
    }
    let mut s = String::new();
    for a in asked {
        let id = a.tag().unwrap_or_else(|| "-".into());
        let place = place(a);
        let state = a.resolution.as_ref().map_or("open", |r| r.kind.word());
        s.push_str(&format!("{id:<4} {state:<9} {}{place}\n", a.kind.label()));
        for l in a.note.lines() {
            s.push_str(&format!("     {l}\n"));
        }
        if let Some(r) = &a.resolution {
            s.push_str(&format!("     ↳ {}\n", r.text));
        }
    }
    s
}

/// " (src/a.rs:12)", or nothing for the general message.
fn place(a: &Asked) -> String {
    match (a.path.as_str(), a.line) {
        ("", _) => String::new(),
        (p, Some(l)) => format!(" ({p}:{l})"),
        (p, None) => format!(" ({p})"),
    }
}

fn item_json(a: &Asked) -> serde_json::Value {
    let mut v = serde_json::json!({
        "id": a.tag(),
        "kind": a.kind,
        "path": a.path,
        "line": a.line,
        "note": a.note,
        "status": a.resolution.as_ref().map_or("open", |r| r.kind.word()),
    });
    if let Some(r) = &a.resolution {
        v["resolution"] = serde_json::to_value(r).unwrap_or_default();
    }
    v
}

/// `src/a.rs:12` -> (`src/a.rs`, 12). A trailing part that isn't a number is part
/// of the path.
fn split_at(at: &str) -> Result<(String, Option<usize>), String> {
    let at = at.trim();
    if at.is_empty() {
        return Err("--at needs a path".into());
    }
    if let Some((p, l)) = at.rsplit_once(':')
        && !p.is_empty()
        && let Ok(n) = l.parse::<usize>()
    {
        if n == 0 {
            return Err("--at: lines start at 1".into());
        }
        return Ok((p.to_owned(), Some(n)));
    }
    Ok((at.to_owned(), None))
}

/// `path` (relative to the current directory) as the session's review names it.
fn display_path(state: &SessionState, path: &str) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    let abs = absolute(&cwd.join(path));
    let key = abs.to_string_lossy().replace('\\', "/");
    if let Some((shown, _)) = state
        .display_map
        .iter()
        .find(|(_, v)| v.replace('\\', "/") == key)
    {
        return shown.clone();
    }
    crate::git::toplevel(&cwd)
        .map(|root| absolute(&root))
        .and_then(|root| abs.strip_prefix(&root).ok().map(Path::to_path_buf))
        .map_or_else(
            || path.replace('\\', "/"),
            |rel| rel.to_string_lossy().replace('\\', "/"),
        )
}

/// `p` with symlinks resolved when it exists, as the session records paths.
fn absolute(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn fail(cmd: &str, e: impl std::fmt::Display) -> ExitCode {
    eprintln!("approbo {cmd}: {e}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::followup::AskKind;

    #[test]
    fn splits_path_and_line() {
        assert_eq!(
            split_at("src/a.rs:12").unwrap(),
            ("src/a.rs".into(), Some(12))
        );
        assert_eq!(split_at("src/a.rs").unwrap(), ("src/a.rs".into(), None));
        assert_eq!(
            split_at("C:\\x\\a.rs").unwrap(),
            ("C:\\x\\a.rs".into(), None)
        );
        assert!(split_at("a.rs:0").is_err());
        assert!(split_at(" ").is_err());
    }

    #[test]
    fn lists_items_with_their_state() {
        let mut open = Asked::new("src/a.rs", AskKind::Reject, "keep lowercase");
        open.id = 3;
        open.line = Some(12);
        let mut done = Asked::new("", AskKind::General, "thanks");
        done.id = 4;
        done.resolution = Some(Resolution {
            kind: ResolutionKind::Answered,
            text: "you're welcome".into(),
            path: None,
            line: None,
        });
        let s = list(&[open, done]);
        assert!(
            s.contains("F3   open      You rejected (src/a.rs:12)"),
            "{s}"
        );
        assert!(s.contains("F4   answered  You said\n"), "{s}");
        assert!(s.contains("↳ you're welcome"), "{s}");
        assert_eq!(list(&[]), "The last review left nothing to address.\n");
    }
}
