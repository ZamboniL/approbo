// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo setup` and `approbo skill`: ask for the reviewer's preferences, wire
//! approbo into the user's coding agent, and teach the agent to explain its changes.

use crate::agents::{self, Agent, InstallHook, Layout};
use clap::{Args, Subcommand};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Options for `approbo setup`.
#[derive(Args, Debug)]
#[command(
    about = "Choose your preferences and connect approbo to your coding agent",
    long_about = "\
Choose your preferences and connect approbo to your coding agent.

In a terminal, asks for your preferences one question at a time (interface,
layout, syntax theme, file order, checks, rules file, commit-when-approved)
and writes them to config.toml, keeping other settings and comments intact.
Then asks which agents you use (any of claude, antigravity, codex, or ones from
plugins) and whether to add their hooks and approbo's skill. For an agent with a permission
list, such as Claude Code, it then asks whether to let the agent run approbo's own
commands (note, notes, feedback, resolve, status, and hook --commit) without a
prompt (--allow-commands); the default is no. The commit command commits only
after a review asks.

--project, --no-skill, --remove, or running without a terminal implies --hooks.

An update doesn't run setup again. When a review opens and a settings file
with approbo's hooks is older than this version's setup, approbo asks whether
to update it, once per version (APPROBO_NO_SETUP_CHECK=1 turns this off)."
)]
pub struct SetupArgs {
    /// Agent pack to connect (default: claude; e.g. claude, antigravity, codex)
    #[arg(long, value_name = "AGENT")]
    pub agent: Option<String>,
    /// Skip the questions: add only the hooks and the skill
    #[arg(long)]
    pub hooks: bool,
    /// Use this repo's agent dir (.claude/, .agents/, ...) instead of the user's
    #[arg(long)]
    pub project: bool,
    /// Print what would be written, and change nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Add only the hooks, not the skill
    #[arg(long)]
    pub no_skill: bool,
    /// Remove approbo's hooks
    #[arg(long, conflicts_with = "no_skill")]
    pub remove: bool,
    /// Also let the agent run approbo's own commands (note, notes, feedback,
    /// resolve, status, and hook --commit when a review asks for a commit)
    /// without asking you first, where the agent has a permission list
    #[arg(long, conflicts_with = "remove")]
    pub allow_commands: bool,
}

/// Options for `approbo skill`.
#[derive(Args, Debug)]
#[command(about = "Print the skill that teaches an agent to work with approbo")]
pub struct SkillArgs {
    #[command(subcommand)]
    pub cmd: Option<SkillCommand>,
}

#[derive(Subcommand, Debug)]
pub enum SkillCommand {
    /// Print where `approbo setup` installs the skill
    Path {
        /// Agent pack (default: claude; e.g. claude, antigravity, codex)
        #[arg(long, value_name = "AGENT")]
        agent: Option<String>,
        /// Use this repo's agent dir instead of the user's
        #[arg(long)]
        project: bool,
    },
}

/// The skill: what an agent needs to know to work well under approbo.
pub const SKILL: &str = r##"---
name: approbo
description: Explain your code changes to the human reviewer with `approbo note`, and reply to each item of their review with `approbo resolve`. Use whenever you change code in a repository where approbo reviews your work (it opens when you finish a turn), and when a message starts with "# Code review of your changes".
---

# Working under approbo

approbo is the reviewer's tool. When you finish a turn, it shows them your
changes hunk by hunk. They approve, reject (with a reason), comment, or ask a
question. The review never changes your files or git's index: every change it
asks for is yours to make. Their decisions come back to you as a message starting
with "# Code review of your changes".

## Explain what isn't obvious

While you work, leave a note on anything the reviewer would otherwise have to
guess about: why you chose this approach, what a non-obvious line protects
against, what you deliberately left out, what you're unsure of. The note shows
over the hunk, next to approbo's own risk flags.

```sh
approbo note src/limiter.rs:31-33 "Refill by elapsed time, not all at once" \
  --why "A burst after a long idle period used to refill the whole bucket."
approbo note src/limiter.rs:18 "Temporary debug output, removed in the next step" --confidence low
approbo note --file src/limiter.rs "Proportional refill for the token bucket"
approbo note --tour src/limiter.rs:31-33 "1. Proportional refill math" --why "Start here, then check callers."
approbo note --summary "Proportional refill, plus tracing for the next step."
```

- `PATH:LINE` or `PATH:START-END` are lines of the file as you left it. Add
  `--old` for lines you removed, or use `--hunk N`, or no lines for the whole file.
- One headline per note, a short `--why` when the reason isn't in the headline.
- Don't narrate the obvious ("add import"). A handful of notes on the parts that
  need judgment beats one on every hunk.
- `--confidence low` tells the reviewer where to look hardest. Be honest.
- Many notes at once: `approbo note --stdin` with
  `{"files":[{"path":"a.rs","annotations":[{"newRange":[3,9],"summary":"...","rationale":"..."}]}]}`.
- Send a whole guided tour in one call: `approbo note --tour --stdin` with one
  `PATH[:LINE[-END]] | title | why` line per step (or a JSON array).

## When the review comes back

- **Approved** hunks are done. Leave them as they are.
- **Rejected** hunks (and **Rejected lines** inside partially decided hunks) are still in your code. Undo or redo each one as its reason says. If you already committed one, commit the fix too.
- **Suggested edits** show a `Suggested edit:` diff block with the exact change the reviewer wants. Apply it in your code (approbo never edits files on disk).
- **Comments**: adjust as asked.
- **Questions**: answer in your reply, and record the answer with
  `approbo resolve ID --answered "answer"` (see below). Don't change the code
  for a question unless the answer shows it's wrong.
- **New project rules**: add them to the rules file the message names, under a
  "Review rules" heading, and follow them from now on.
- **Commit**: the reviewer wants the work committed. When the message gives a
  `approbo hook --commit` command, commit with that command and nothing else: it
  commits the files this session changed, so don't change them first. Run it
  as a shell command of its own, never chained with `cd`, `&&`, `;` or other
  commands: a rule that lets you run it without asking, or approbo running it for
  you when your sandbox can't write to `.git`, only applies to it alone. When it
  says not to commit yet, address everything else; the next review asks again.
  Otherwise commit once everything else in the review is addressed.

## Reply to each item

In a session's review, every item has an id in brackets, like `[F3]`. Once
you've dealt with one, record what you did, and the reviewer sees your reply
right under the item in the next review:

```sh
approbo resolve F3 --fixed "Switched the println to tracing::debug!"
approbo resolve F4 --answered "Millis keep the division in integers."
approbo resolve F5 --declined "The old name is part of the public API."
approbo resolve F6 --fixed "Moved the check to the caller" --at src/api.rs:42
```

- Resolve every item: fixed, answered, or declined with a real reason. Declining
  is fine when you have one; ignoring an item isn't.
- Only say `--fixed` once the code is changed. approbo checks: an item you call
  fixed in a file you didn't touch again is shown as not addressed.
- `--at PATH:LINE` when the fix is somewhere other than where the item was.
- `approbo feedback` lists the items and what you've recorded so far.
- `approbo status` shows which hunks the reviewer hasn't approved yet, with the
  items on each, and which files they approved. Check it before reworking code:
  leave approved hunks as they are.
- A message without ids (a review outside a session) has nothing to resolve:
  answer questions on their lines with `approbo note PATH:LINE "answer"` instead.

`approbo notes` lists the notes waiting for the next review, and
`approbo notes --reviewer --json` shows what the reviewer has decided so far in a
review that's open but not submitted yet.
"##;

fn resolve_home(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    home.filter(|v| !v.is_empty())
        .or_else(|| userprofile.filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn home() -> Option<PathBuf> {
    resolve_home(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

/// The agent's directory (`~/.claude` for Claude Code) in the home directory, or
/// in the repo with `project`.
pub(super) fn agent_dir(agent: &Agent, project: bool) -> Result<PathBuf, String> {
    let i = &agent.install;
    if project {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let repo = crate::git::toplevel(&cwd).ok_or("--project needs a git repository")?;
        Ok(repo.join(&i.project_dir))
    } else if let Some(rest) = i.user_dir.strip_prefix("~/") {
        Ok(home()
            .ok_or("no home directory (HOME is not set)")?
            .join(rest))
    } else {
        Ok(PathBuf::from(&i.user_dir))
    }
}

/// The agent's settings file in `dir`.
fn settings_file(agent: &Agent, dir: &Path) -> PathBuf {
    dir.join(&agent.install.settings)
}

fn resolve_agent(name: Option<&str>) -> Result<&'static Agent, String> {
    match name {
        None => Ok(agents::default()),
        Some(n) => agents::get(n).ok_or_else(|| {
            format!(
                "unknown agent `{n}` (available: {})",
                agents::names().join(", ")
            )
        }),
    }
}

/// The hook command for `agent`: this program, by name when it's the one on `PATH`.
fn hook_command(agent: &Agent) -> String {
    let c = crate::notes::command();
    let bin = if c.contains(' ') {
        format!("\"{c}\"")
    } else {
        c
    };
    if agent.name == agents::default().name {
        format!("{bin} hook")
    } else {
        format!("{bin} hook --agent {}", agent.name)
    }
}

/// The approbo binary path from a hook command (`approbo hook` or
/// `approbo hook --agent <name>`), or `None` for any other command.
fn hook_binary(command: &str) -> Option<&str> {
    let trimmed = command.trim();
    let bin = if let Some(rest) = trimmed.strip_suffix(" hook") {
        rest
    } else if let Some((head, tail)) = trimmed.rsplit_once(" hook --agent ")
        && !tail.is_empty()
        && !tail.contains(char::is_whitespace)
    {
        head
    } else {
        return None;
    };
    let bin = bin.trim_matches('"');
    (["approbo", "approbo.exe"].contains(&bin)
        || ["/approbo", "\\approbo", "/approbo.exe", "\\approbo.exe"]
            .iter()
            .any(|end| bin.ends_with(end)))
    .then_some(bin)
}

/// Whether one hook command is approbo's hook.
fn is_our_hook(h: &serde_json::Value) -> bool {
    h["command"]
        .as_str()
        .is_some_and(|c| hook_binary(c).is_some())
}

/// Whether a hook entry runs approbo's hook.
fn is_ours(entry: &serde_json::Value) -> bool {
    entry["hooks"]
        .as_array()
        .is_some_and(|hs| hs.iter().any(is_our_hook))
}

/// `entry` without approbo's hook commands; `None` when nothing else is left in it.
fn without_ours(mut entry: serde_json::Value) -> Option<serde_json::Value> {
    let hs = entry["hooks"].as_array_mut()?;
    hs.retain(|h| !is_our_hook(h));
    (!hs.is_empty()).then_some(entry)
}

/// Strip approbo's hooks from one event's hook list, preserving third-party entries.
fn strip_ours_from_list(list: &mut Vec<serde_json::Value>) {
    *list = std::mem::take(list)
        .into_iter()
        .filter_map(|e| {
            if is_our_hook(&e) {
                None
            } else if is_ours(&e) {
                without_ours(e)
            } else {
                Some(e)
            }
        })
        .collect();
}

/// `settings` with `agent`'s approbo hooks added (or, with `remove`, taken out).
/// Returns whether anything changed.
pub fn edit_settings(
    agent: &Agent,
    settings: &mut serde_json::Value,
    command: &str,
    remove: bool,
) -> bool {
    use serde_json::{Value, json};
    if !settings.is_object() {
        *settings = json!({});
    }
    let before = settings.clone();
    match agent.install.layout {
        Layout::NamedHook => {
            let root = settings.as_object_mut().expect("an object");
            if remove {
                root.remove("approbo");
            } else {
                let mut entry = serde_json::Map::new();
                for InstallHook {
                    event,
                    matcher,
                    timeout,
                } in &agent.install.hooks
                {
                    let handler = json!({
                        "type": "command",
                        "command": command,
                        "timeout": timeout
                    });
                    let list = match matcher {
                        Some(m) => json!([{ "matcher": m, "hooks": [handler] }]),
                        None => json!([handler]),
                    };
                    entry.insert(event.clone(), list);
                }
                root.insert("approbo".into(), Value::Object(entry));
            }
            return *settings != before && settings != &Value::Null;
        }
        Layout::MatcherGroups => {}
    }
    if remove {
        let Some(hooks) = settings
            .as_object_mut()
            .and_then(|obj| obj.get_mut("hooks"))
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        hooks.retain(|_, val| {
            let Some(list) = val.as_array_mut() else {
                return true;
            };
            // Only approbo's commands go: an entry that also runs something else
            // keeps it.
            strip_ours_from_list(list);
            !list.is_empty()
        });
        if hooks.is_empty() {
            settings.as_object_mut().expect("an object").remove("hooks");
        }
        return *settings != before && settings != &Value::Null;
    }
    let hooks = settings
        .as_object_mut()
        .expect("an object")
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let hooks = hooks.as_object_mut().expect("an object");
    let expected: std::collections::HashSet<&str> = agent
        .install
        .hooks
        .iter()
        .map(|h| h.event.as_str())
        .collect();
    hooks.retain(|event, val| {
        if expected.contains(event.as_str()) {
            return true;
        }
        let Some(list) = val.as_array_mut() else {
            return true;
        };
        strip_ours_from_list(list);
        !list.is_empty()
    });
    for InstallHook {
        event,
        matcher,
        timeout,
    } in &agent.install.hooks
    {
        let list = hooks.entry(event.as_str()).or_insert_with(|| json!([]));
        if !list.is_array() {
            *list = json!([]);
        }
        let list = list.as_array_mut().expect("an array");
        // A hook added by hand or by an older version may point at a binary
        // that moved, or time out too soon: the first one becomes this
        // program with approbo's timeout, and any others go. If a shared matcher
        // group has third-party hooks under a different matcher, split approbo out
        // into its own entry instead of mutating the third-party matcher.
        let mut kept = false;
        *list = std::mem::take(list)
            .into_iter()
            .filter_map(|mut e| {
                if !is_ours(&e) {
                    return Some(e);
                }
                let matcher_matches = match (e.get("matcher"), matcher.as_deref()) {
                    (None, None) => true,
                    (Some(v), None) => v.as_str() == Some(""),
                    (Some(v), Some(m)) => v.as_str() == Some(m),
                    (None, Some(_)) => false,
                };
                let has_others = e["hooks"]
                    .as_array()
                    .is_some_and(|hs| hs.iter().any(|h| !is_our_hook(h)));
                if has_others && !matcher_matches {
                    return without_ours(e);
                }
                let mut updated_here = false;
                let hs = e["hooks"].as_array_mut()?;
                hs.retain_mut(|h| {
                    if !is_our_hook(h) {
                        return true;
                    }
                    if kept {
                        return false;
                    }
                    kept = true;
                    updated_here = true;
                    h["type"] = json!("command");
                    h["command"] = json!(command);
                    h["timeout"] = json!(timeout);
                    true
                });
                let empty = hs.is_empty();
                if updated_here {
                    if let Some(m) = matcher {
                        e["matcher"] = json!(m);
                    } else if !has_others && let Some(obj) = e.as_object_mut() {
                        obj.remove("matcher");
                    }
                }
                (!empty).then_some(e)
            })
            .collect();
        if !kept {
            let mut entry = json!({
                "hooks": [{ "type": "command", "command": command, "timeout": timeout }]
            });
            if let Some(m) = matcher {
                entry["matcher"] = json!(m);
            }
            list.push(entry);
        }
        if list.is_empty() {
            hooks.remove(event.as_str());
        }
    }
    if hooks.is_empty() {
        settings.as_object_mut().expect("an object").remove("hooks");
    }
    *settings != before && settings != &Value::Null
}

/// The permission rule that lets `agent` run `approbo hook --commit` without a
/// prompt, for the binary the hook `command` runs: that binary writes the commit
/// command into the review's feedback. The command commits only after a review
/// asked for a commit, so allowing it allows no commit the reviewer didn't ask for.
fn commit_rule(agent: &Agent, command: &str) -> Option<String> {
    let template = agent.install.permission.as_deref()?;
    let bin = hook_binary(command)
        .unwrap_or_else(|| command.trim().trim_end_matches(" hook").trim_matches('"'));
    Some(template.replace("{bin}", bin))
}

/// Whether `rule` is a `approbo hook --commit` allow rule for `agent`, for any
/// approbo binary.
fn is_commit_rule(agent: &Agent, rule: &str) -> bool {
    let Some(template) = agent.install.permission.as_deref() else {
        return false;
    };
    let Some((prefix, suffix)) = template.split_once("{bin}") else {
        return false;
    };
    rule.strip_prefix(prefix)
        .and_then(|r| r.strip_suffix(suffix))
        .is_some_and(|c| is_our_hook(&serde_json::json!({ "command": format!("{c} hook") })))
}

/// The commands an agent runs to work with approbo, that `setup --allow-commands`
/// lets it run without a prompt. Each only reads or writes approbo's own notes
/// and session state: none changes the user's files or git.
pub const AGENT_COMMANDS: &[&str] = &["note", "notes", "feedback", "resolve", "status"];

/// The rules that let `agent` run each of [`AGENT_COMMANDS`] without a prompt, for
/// the binary the hook `command` runs. Empty for an agent with no permission list.
fn command_rules(agent: &Agent, command: &str) -> Vec<String> {
    let Some(template) = agent.install.command_permission.as_deref() else {
        return Vec::new();
    };
    let bin = hook_binary(command)
        .unwrap_or_else(|| command.trim().trim_end_matches(" hook").trim_matches('"'));
    AGENT_COMMANDS
        .iter()
        .map(|c| template.replace("{bin}", bin).replace("{command}", c))
        .collect()
}

/// Whether `rule` is one of `agent`'s [`command_rules`], for any approbo binary.
fn is_command_rule(agent: &Agent, rule: &str) -> bool {
    let Some(template) = agent.install.command_permission.as_deref() else {
        return false;
    };
    let Some((prefix, rest)) = template.split_once("{bin}") else {
        return false;
    };
    let Some((between, suffix)) = rest.split_once("{command}") else {
        return false;
    };
    let Some(middle) = rule
        .strip_prefix(prefix)
        .and_then(|r| r.strip_suffix(suffix))
    else {
        return false;
    };
    AGENT_COMMANDS.iter().any(|c| {
        middle
            .strip_suffix(c)
            .and_then(|r| r.strip_suffix(between))
            .is_some_and(|bin| {
                is_our_hook(&serde_json::json!({ "command": format!("{bin} hook") }))
            })
    })
}

/// `settings` with `agent`'s [`command_rules`] for the hook `command` added (or,
/// with `remove`, every one of them taken out, for any binary). Rules for a
/// binary that moved are replaced. Returns whether anything changed.
pub fn edit_command_permissions(
    agent: &Agent,
    settings: &mut serde_json::Value,
    command: &str,
    remove: bool,
) -> bool {
    let rules = command_rules(agent, command);
    if rules.is_empty() {
        return false;
    }
    edit_allow(
        settings,
        |r| !is_command_rule(agent, r) || (!remove && rules.iter().any(|x| x == r)),
        if remove { &[] } else { &rules },
    )
}

/// `settings` with its `permissions.allow` list keeping only the rules `keep`
/// says, then with `add` appended where missing. Leaves no empty list or object.
fn edit_allow(
    settings: &mut serde_json::Value,
    keep: impl Fn(&str) -> bool,
    add: &[String],
) -> bool {
    use serde_json::json;
    if !settings.is_object() {
        *settings = json!({});
    }
    let before = settings.clone();
    let obj = settings.as_object_mut().expect("an object");
    let perms = obj.entry("permissions").or_insert_with(|| json!({}));
    if !perms.is_object() {
        *perms = json!({});
    }
    let perms = perms.as_object_mut().expect("an object");
    let allow = perms.entry("allow").or_insert_with(|| json!([]));
    if !allow.is_array() {
        *allow = json!([]);
    }
    let list = allow.as_array_mut().expect("an array");
    list.retain(|r| r.as_str().is_none_or(&keep));
    for rule in add {
        if !list.iter().any(|r| r.as_str() == Some(rule)) {
            list.push(json!(rule));
        }
    }
    if list.is_empty() {
        perms.remove("allow");
    }
    if perms.is_empty() {
        obj.remove("permissions");
    }
    *settings != before
}

/// `settings` with `agent`'s `approbo hook --commit` allow rule added as `rule`
/// (or, with `remove`, taken out). Returns whether anything changed.
pub fn edit_permission(
    agent: &Agent,
    settings: &mut serde_json::Value,
    rule: &str,
    remove: bool,
) -> bool {
    // An older rule for a binary that moved goes; this one stays where it is.
    let add = if remove {
        Vec::new()
    } else {
        vec![rule.to_owned()]
    };
    edit_allow(
        settings,
        |r| !is_commit_rule(agent, r) || (!remove && r == rule),
        &add,
    )
}

/// `approbo setup ...`.
pub fn setup(args: SetupArgs) -> ExitCode {
    let questions = !(args.agent.is_some()
        || args.hooks
        || args.project
        || args.no_skill
        || args.remove
        || args.allow_commands)
        && std::io::stdin().is_terminal();
    let done = if questions {
        super::wizard::run(args.dry_run)
    } else {
        resolve_agent(args.agent.as_deref()).and_then(|agent| {
            run_setup(
                agent,
                Opts {
                    project: args.project,
                    dry: args.dry_run,
                    no_skill: args.no_skill,
                    remove: args.remove,
                    allow_commands: args.allow_commands,
                },
            )
        })
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("approbo setup: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What `approbo setup` does for one agent.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Opts {
    /// The repository's agent directory instead of the user's.
    pub project: bool,
    /// Print what would be written instead.
    pub dry: bool,
    /// Leave the skill out.
    pub no_skill: bool,
    /// Take approbo out instead.
    pub remove: bool,
    /// Also allow approbo's agent commands ([`AGENT_COMMANDS`]) and the commit a
    /// review asks for. Without it, rules already there stay as they are;
    /// `remove` takes them out.
    pub allow_commands: bool,
}

pub(super) fn run_setup(agent: &Agent, opts: Opts) -> Result<(), String> {
    write_setup(agent, opts, &hook_command(agent))
}

/// [`run_setup`] with the hooks running `command`.
fn write_setup(agent: &Agent, opts: Opts, command: &str) -> Result<(), String> {
    let dir = agent_dir(agent, opts.project)?;
    write_setup_in(agent, &dir, opts, command)
}

fn write_setup_in(agent: &Agent, dir: &Path, opts: Opts, command: &str) -> Result<(), String> {
    let Opts {
        dry,
        no_skill,
        remove,
        allow_commands,
        ..
    } = opts;
    let file = settings_file(agent, dir);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let mut settings: serde_json::Value = if text.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&text).map_err(|e| {
            format!(
                "{} isn't valid JSON ({e}); fix it first, approbo won't overwrite it",
                file.display()
            )
        })?
    };
    let hooks = edit_settings(agent, &mut settings, command, remove);
    // The permission rules are added only when asked for, and kept as they are
    // otherwise; removing approbo takes them out.
    let edit_rules = remove || allow_commands;
    let rule = commit_rule(agent, command);
    let allowed = edit_rules
        && rule
            .as_deref()
            .is_some_and(|r| edit_permission(agent, &mut settings, r, remove));
    let commands = edit_rules && edit_command_permissions(agent, &mut settings, command, remove);
    let changed = hooks || allowed || commands;
    let out = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())? + "\n";
    if dry {
        println!("# {}", file.display());
        print!("{out}");
    } else if changed {
        if file.exists() {
            let backup = file.with_extension("json.bak-approbo");
            std::fs::copy(&file, &backup).map_err(|e| format!("{}: {e}", backup.display()))?;
            eprintln!("approbo: saved the old settings to {}", backup.display());
        }
        crate::store::write_atomic(&file, &out).map_err(|e| format!("{}: {e}", file.display()))?;
        eprintln!(
            "approbo: {} {}",
            if remove {
                "removed approbo's hooks from"
            } else if runs_our_hook(agent, &text) {
                "updated approbo's hooks in"
            } else {
                "added approbo's hooks to"
            },
            file.display()
        );
        if allowed
            && !remove
            && let Some(rule) = rule.as_deref()
        {
            eprintln!(
                "approbo: allowed `{rule}`, so the agent can commit when a review asks it to \
                 (it commits only after a review asks, and only the session's files)"
            );
        }
        if commands && !remove {
            eprintln!(
                "approbo: allowed the agent to run `approbo {}` without asking",
                AGENT_COMMANDS.join("`, `approbo ")
            );
        }
    } else {
        eprintln!(
            "approbo: {} already {} approbo's hooks",
            file.display(),
            if remove { "has none of" } else { "has" }
        );
    }
    warn_elsewhere(agent, &file, remove);
    if remove || no_skill {
        return Ok(());
    }
    let Some(skill) = skill_path(agent, dir) else {
        return Ok(());
    };
    if dry {
        println!("# {}\n(the output of `approbo skill`)", skill.display());
        return Ok(());
    }
    if std::fs::read_to_string(&skill).ok().as_deref() == Some(SKILL) {
        return Ok(());
    }
    crate::store::write_atomic(&skill, SKILL).map_err(|e| format!("{}: {e}", skill.display()))?;
    eprintln!(
        "approbo: installed the approbo skill in {}",
        skill.display()
    );
    Ok(())
}

/// Whether the settings in `text` run approbo's hook for any event of `agent`.
fn runs_our_hook(agent: &Agent, text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .is_some_and(|s| our_command(agent, &s).is_some())
}

/// Tell the reviewer about approbo's hooks in a settings file other than
/// `file`: with both, the agent runs the hook twice in this repo, and after
/// `--remove` the other file still runs it.
fn warn_elsewhere(agent: &Agent, file: &Path, remove: bool) {
    let flag = if agent.name == agents::default().name {
        String::new()
    } else {
        format!(" --agent {}", agent.name)
    };
    let mut others = Vec::new();
    if let Ok(user) = agent_dir(agent, false) {
        others.push((
            settings_file(agent, &user),
            format!("approbo setup{flag} --remove"),
        ));
    }
    if let Some(repo) = std::env::current_dir()
        .ok()
        .and_then(|d| crate::git::toplevel(&d))
    {
        let dir = repo.join(&agent.install.project_dir);
        others.push((
            settings_file(agent, &dir),
            format!("approbo setup{flag} --remove --project"),
        ));
        for extra in &agent.install.other_settings {
            others.push((dir.join(extra), String::new()));
        }
    }
    for (other, how) in others {
        if other == file || !std::fs::read_to_string(&other).is_ok_and(|t| runs_our_hook(agent, &t))
        {
            continue;
        }
        let fix = if how.is_empty() {
            "edit it to take them out".to_owned()
        } else {
            format!("run `{how}` to take them out")
        };
        if remove {
            eprintln!(
                "approbo: {} still has approbo's hooks; {fix}",
                other.display()
            );
        } else {
            eprintln!(
                "approbo: {} also has approbo's hooks, so the hook runs twice in this repo; {fix}",
                other.display()
            );
        }
    }
}

/// A settings file with approbo's hooks that this version's `setup` would change:
/// it was set up by an older approbo, which an update replaced without running
/// `setup` again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stale {
    /// The settings file.
    pub file: PathBuf,
    /// The agent pack this setup belongs to.
    pub agent: String,
    project: bool,
    /// The hook command already there, kept when the setup is refreshed.
    command: String,
    /// Whether the skill is installed next to it, so a refresh updates it too.
    skill: bool,
    /// What it's missing, for the question.
    pub missing: Vec<&'static str>,
}

/// The hook command approbo's hooks in `settings` run, if it has any.
fn our_command(agent: &Agent, settings: &serde_json::Value) -> Option<String> {
    let key = match agent.install.layout {
        Layout::MatcherGroups => "hooks",
        Layout::NamedHook => "approbo",
    };
    let events = settings[key].as_object()?;
    for list in events.values().filter_map(serde_json::Value::as_array) {
        for entry in list {
            if is_our_hook(entry) {
                return entry["command"].as_str().map(String::from);
            }
            if let Some(hs) = entry["hooks"].as_array()
                && let Some(h) = hs.iter().find(|h| is_our_hook(h))
            {
                return h["command"].as_str().map(String::from);
            }
        }
    }
    None
}

/// What `text` (a settings file in `dir`) lacks of this version's setup, keeping
/// the hook command it already has. `None` when it has no approbo hooks: it was
/// never set up, and approbo doesn't ask to set it up.
fn stale_in(agent: &Agent, dir: &Path, text: &str, project: bool) -> Option<Stale> {
    let settings: serde_json::Value = serde_json::from_str(text).ok()?;
    let command = our_command(agent, &settings)?;
    let mut missing = Vec::new();
    if edit_settings(agent, &mut settings.clone(), &command, false) {
        missing.push("newer hooks");
    }
    // The permission rules are optional (`--allow-commands`): their absence isn't
    // something to bring up to date.
    let skill = skill_path(agent, dir).and_then(|p| std::fs::read_to_string(p).ok());
    if skill.as_deref().is_some_and(|s| s != SKILL) {
        missing.push("the newer skill");
    }
    (!missing.is_empty()).then(|| Stale {
        file: settings_file(agent, dir),
        agent: agent.name.clone(),
        project,
        command,
        skill: skill.is_some(),
        missing,
    })
}

/// The settings files (user and project, for each known agent) whose approbo
/// setup is out of date.
pub fn stale() -> Vec<Stale> {
    stale_for(None)
}

/// Like [`stale`], inspecting project-level hooks in `target`'s repository
/// (or the current directory's repository when `target` is `None`).
pub fn stale_for(target: Option<&Path>) -> Vec<Stale> {
    let project_repo = match target {
        Some(p) => crate::git::toplevel(p),
        None => std::env::current_dir()
            .ok()
            .and_then(|d| crate::git::toplevel(&d)),
    };
    let mut out = Vec::new();
    for agent in agents::all() {
        let mut dirs = Vec::new();
        if let Ok(d) = agent_dir(agent, false) {
            dirs.push((d, false));
        }
        if let Some(repo) = &project_repo {
            let d = repo.join(&agent.install.project_dir);
            if dirs.iter().all(|(u, _)| *u != d) {
                dirs.push((d, true));
            }
        }
        for (dir, project) in dirs {
            let Ok(text) = std::fs::read_to_string(settings_file(agent, &dir)) else {
                continue;
            };
            if let Some(s) = stale_in(agent, &dir, &text, project) {
                out.push(s);
            }
        }
    }
    out
}

/// Where the reviewer's "not now" is kept: the version they declined.
fn declined_path() -> PathBuf {
    crate::highlight::config_dir().join("setup-declined")
}

/// The out-of-date setups to offer to refresh: none when the reviewer declined
/// for this version, or in tests, CI and scripted runs.
pub fn offer() -> Vec<Stale> {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if [
        "APPROBO_NO_SETUP_CHECK",
        "APPROBO_SCRIPT",
        "APPROBO_SCREENSHOT",
        "CI",
    ]
    .iter()
    .any(|k| set(k))
    {
        return Vec::new();
    }
    let declined = std::fs::read_to_string(declined_path()).unwrap_or_default();
    if declined.trim() == crate::update::CURRENT_VERSION {
        return Vec::new();
    }
    stale()
}

/// Don't offer again until the next version.
pub fn decline() {
    let _ = crate::store::write_atomic(
        &declined_path(),
        format!("{}\n", crate::update::CURRENT_VERSION),
    );
}

fn dir_from_settings_file(agent: &Agent, file: &Path) -> Option<PathBuf> {
    let mut dir = file.to_path_buf();
    for _ in Path::new(&agent.install.settings).components() {
        if !dir.pop() {
            return None;
        }
    }
    Some(if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir
    })
}

/// Bring each of `list` up to date, keeping its hook command.
pub fn refresh(list: &[Stale]) -> Result<(), String> {
    for s in list {
        let agent = agents::get(&s.agent).unwrap_or_else(agents::default);
        let dir = match dir_from_settings_file(agent, &s.file) {
            Some(d) => d,
            None => agent_dir(agent, s.project)?,
        };
        let opts = Opts {
            no_skill: !s.skill,
            ..Opts::default()
        };
        write_setup_in(agent, &dir, opts, &s.command)?;
    }
    Ok(())
}

/// One line saying what's out of date, for the question.
pub fn describe(list: &[Stale]) -> String {
    let parts: Vec<String> = list
        .iter()
        .map(|s| {
            let file = home().map_or_else(|| s.file.display().to_string(), |h| tilde(&s.file, &h));
            format!("{file} is missing {}", s.missing.join(", "))
        })
        .collect();
    let label = list
        .first()
        .filter(|first| list.iter().all(|s| s.agent == first.agent))
        .and_then(|s| agents::get(&s.agent))
        .map_or("agent", |a| a.display.as_str());
    format!(
        "This approbo changed its {label} setup: {}",
        parts.join("; ")
    )
}

/// `path` with the home directory `home` written as `~`, to keep the question short.
fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        // Joined component by component so every separator is the platform's own:
        // `rest` keeps the text it had, `/` and all, even on Windows.
        Ok(rest) if !home.as_os_str().is_empty() => rest
            .components()
            .fold(PathBuf::from("~"), |p, c| p.join(c))
            .display()
            .to_string(),
        _ => path.display().to_string(),
    }
}

/// Read a `[Y/n]` answer from `r`. Returns `None` on EOF or read error so
/// aborting the prompt never modifies settings.
fn read_confirmation(r: &mut impl std::io::BufRead) -> Option<bool> {
    let mut answer = String::new();
    match r.read_line(&mut answer) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        )),
    }
}

/// Before a review in a terminal: ask whether to bring an out-of-date setup up to
/// date. Asks once per version; "no" waits for the next one.
pub fn offer_in_terminal() {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return;
    }
    let list = offer();
    if list.is_empty() {
        return;
    }
    eprintln!("approbo: {}.", describe(&list));
    eprint!("approbo: update it now? [Y/n] ");
    let Some(confirm) = read_confirmation(&mut std::io::stdin().lock()) else {
        return;
    };
    if confirm {
        if let Err(e) = refresh(&list) {
            eprintln!("approbo setup: {e}");
        }
    } else {
        decline();
        eprintln!(
            "approbo: left it as it is; run `approbo setup --hooks` when you want it \
             (approbo asks again after the next update)"
        );
    }
}

fn skill_path(agent: &Agent, dir: &Path) -> Option<PathBuf> {
    let skill = agent.install.skill.as_deref()?;
    // `..` steps out of the agent's directory (Codex reads skills from the
    // `.agents/` next to its `.codex/`): resolve it here, so the path shown is plain.
    let mut path = dir.to_path_buf();
    for part in Path::new(skill).components() {
        match part {
            std::path::Component::ParentDir => {
                path.pop();
            }
            std::path::Component::CurDir => {}
            other => path.push(other),
        }
    }
    Some(path)
}

/// `approbo skill ...`.
pub fn skill(args: SkillArgs) -> ExitCode {
    match args.cmd {
        None => {
            print!("{SKILL}");
            ExitCode::SUCCESS
        }
        Some(SkillCommand::Path { agent, project }) => {
            let path = resolve_agent(agent.as_deref()).and_then(|agent| {
                let dir = agent_dir(agent, project)?;
                skill_path(agent, &dir)
                    .ok_or_else(|| format!("{} does not use a skill file", agent.display))
            });
            match path {
                Ok(p) => {
                    println!("{}", p.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("approbo skill: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude() -> &'static Agent {
        agents::default()
    }

    #[test]
    fn skill_paths_resolve_parent_dirs() {
        let codex = agents::get("codex").unwrap();
        assert_eq!(
            skill_path(codex, Path::new("/h/.codex")).unwrap(),
            Path::new("/h/.agents/skills/approbo/SKILL.md")
        );
        assert_eq!(
            skill_path(claude(), Path::new("/h/.claude")).unwrap(),
            Path::new("/h/.claude/skills/approbo/SKILL.md")
        );
    }

    #[test]
    fn allows_approbo_hook_commit_once_and_removes_it() {
        let a = claude();
        let rule = "Bash(approbo hook --commit *)";
        let mut s = json!({ "permissions": { "allow": ["Bash(ls)", "Bash(/old/approbo hook --commit *)"] } });
        // An old binary's rule is replaced; other rules stay.
        assert!(edit_permission(a, &mut s, rule, false));
        assert_eq!(s["permissions"]["allow"], json!(["Bash(ls)", rule]));
        assert!(!edit_permission(a, &mut s, rule, false));
        assert!(edit_permission(a, &mut s, rule, true));
        assert_eq!(s, json!({ "permissions": { "allow": ["Bash(ls)"] } }));
        // Nothing else there: no empty permissions are left behind.
        let mut s = json!({});
        assert!(edit_permission(a, &mut s, rule, false));
        assert!(edit_permission(a, &mut s, rule, true));
        assert_eq!(s, json!({}));
    }

    #[test]
    fn adds_hooks_once_and_keeps_other_settings() {
        let a = claude();
        let mut s = json!({
            "theme": "dark",
            "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "other" }] }] }
        });
        assert!(edit_settings(a, &mut s, "approbo hook", false));
        assert_eq!(s["theme"], "dark");
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(s["hooks"]["Stop"][1]["hooks"][0]["timeout"], 86_400);
        assert_eq!(
            s["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
            "approbo hook"
        );
        // Again: nothing changes.
        assert!(!edit_settings(a, &mut s, "approbo hook", false));
        // Remove: only ours go.
        assert!(edit_settings(a, &mut s, "approbo hook", true));
        assert_eq!(
            s,
            json!({
                "theme": "dark",
                "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "other" }] }] }
            })
        );
    }

    #[test]
    fn recognizes_absolute_and_quoted_commands() {
        let e = |c: &str| json!({ "hooks": [{ "type": "command", "command": c }] });
        assert!(is_ours(&e("approbo hook")));
        assert!(is_ours(&e("/home/u/.cargo/bin/approbo hook")));
        assert!(is_ours(&e(
            "\"C:\\Program Files\\approbo\\approbo.exe\" hook"
        )));
        assert!(!is_ours(&e("approboish hook")));
        assert!(!is_ours(&e("other")));
    }

    #[test]
    fn removing_keeps_other_commands_in_the_same_entry() {
        let a = claude();
        let mut s = json!({
            "hooks": { "Stop": [{
                "matcher": "",
                "hooks": [
                    { "type": "command", "command": "approbo hook" },
                    { "type": "command", "command": "notify-send done" }
                ]
            }] }
        });
        assert!(edit_settings(a, &mut s, "approbo hook", true));
        assert_eq!(
            s["hooks"]["Stop"],
            json!([{
                "matcher": "",
                "hooks": [{ "type": "command", "command": "notify-send done" }]
            }])
        );
        // Adding again: the entry with the other command isn't approbo's any more.
        assert!(edit_settings(a, &mut s, "approbo hook", false));
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn rewrites_old_hooks_to_this_program_and_drops_duplicates() {
        let a = claude();
        let mut s = json!({
            "hooks": {
                "Stop": [
                    { "hooks": [
                        { "type": "command", "command": "/old/bin/approbo hook", "timeout": 600 },
                        { "type": "command", "command": "notify-send done" }
                    ] },
                    { "hooks": [{ "type": "command", "command": "approbo hook" }] }
                ],
                "UserPromptSubmit": [
                    { "hooks": [{ "type": "command", "command": "approbo hook", "timeout": 30 }] }
                ]
            }
        });
        assert!(edit_settings(a, &mut s, "/new/bin/approbo hook", false));
        assert_eq!(
            s["hooks"]["Stop"],
            json!([{ "hooks": [
                { "type": "command", "command": "/new/bin/approbo hook", "timeout": 86_400 },
                { "type": "command", "command": "notify-send done" }
            ] }])
        );
        assert_eq!(
            s["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
            "/new/bin/approbo hook"
        );
        assert_eq!(s["hooks"]["SessionEnd"].as_array().unwrap().len(), 1);
        assert!(!edit_settings(a, &mut s, "/new/bin/approbo hook", false));
    }

    #[test]
    fn finds_our_hook_in_any_event() {
        let a = claude();
        assert!(runs_our_hook(
            a,
            r#"{"hooks":{"Notification":[{"hooks":[{"command":"approbo hook"}]}]}}"#
        ));
        assert!(!runs_our_hook(
            a,
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"other"}]}]}}"#
        ));
        assert!(!runs_our_hook(a, "not json"));
        assert!(!runs_our_hook(a, "{}"));
    }

    #[test]
    fn edits_named_hook_layout_for_antigravity() {
        let a = agents::get("antigravity").unwrap();
        let cmd = "approbo hook --agent antigravity";
        let mut s = json!({
            "other-hook": { "Stop": [{ "type": "command", "command": "echo hi" }] }
        });
        assert!(edit_settings(a, &mut s, cmd, false));
        assert!(s["other-hook"].is_object());
        assert_eq!(s["approbo"]["Stop"][0]["command"], cmd);
        assert_eq!(s["approbo"]["Stop"][0]["timeout"], 86_400);
        assert_eq!(s["approbo"]["PreToolUse"][0]["hooks"][0]["command"], cmd);
        assert!(runs_our_hook(a, &s.to_string()));
        assert!(!edit_settings(a, &mut s, cmd, false));
        assert!(edit_settings(a, &mut s, cmd, true));
        assert_eq!(
            s,
            json!({
                "other-hook": { "Stop": [{ "type": "command", "command": "echo hi" }] }
            })
        );
    }

    #[test]
    fn finds_what_an_older_setup_is_missing() {
        let a = claude();
        let dir = crate::testutil::temp_dir("stale-setup");
        let dir = dir.as_path();
        // Never set up: nothing to offer.
        assert_eq!(stale_in(a, dir, r#"{"theme":"dark"}"#, false), None);
        // Set up by an older approbo: hooks without PostToolUse.
        let old = json!({ "hooks": {
            "Stop": [{ "hooks": [{ "type": "command", "command": "/opt/approbo hook", "timeout": 86_400 }] }]
        } });
        let s = stale_in(a, dir, &old.to_string(), false).expect("stale");
        assert_eq!(s.command, "/opt/approbo hook");
        // The permission rules are optional, so not having them isn't missing.
        assert_eq!(s.missing, ["newer hooks"]);
        assert!(!s.skill);
        // Up to date with its own command, whichever binary checks.
        let mut current = old.clone();
        edit_settings(a, &mut current, "/opt/approbo hook", false);
        assert_eq!(stale_in(a, dir, &current.to_string(), false), None);
        // An installed skill that's older than this version's.
        crate::store::write_atomic(&skill_path(a, dir).unwrap(), "old skill").unwrap();
        let s = stale_in(a, dir, &current.to_string(), false).expect("stale skill");
        assert_eq!(s.missing, ["the newer skill"]);
        assert!(s.skill);
    }

    #[test]
    fn writes_the_home_directory_as_a_tilde() {
        let home = Path::new("/home/you");
        assert_eq!(
            tilde(Path::new("/home/you/.claude/settings.json"), home),
            Path::new("~")
                .join(".claude")
                .join("settings.json")
                .display()
                .to_string()
        );
        assert_eq!(
            tilde(Path::new("/srv/repo/.claude/settings.json"), home),
            "/srv/repo/.claude/settings.json"
        );
        // A sibling that only shares the prefix as text stays as it is.
        assert_eq!(
            tilde(Path::new("/home/yours/.claude/settings.json"), home),
            "/home/yours/.claude/settings.json"
        );
    }

    #[test]
    fn commit_rule_names_the_hooks_binary() {
        let a = claude();
        assert_eq!(
            commit_rule(a, "approbo hook").as_deref(),
            Some("Bash(approbo hook --commit *)")
        );
        assert_eq!(
            commit_rule(a, "\"C:\\Program Files\\approbo.exe\" hook").as_deref(),
            Some("Bash(C:\\Program Files\\approbo.exe hook --commit *)")
        );
    }

    #[test]
    fn permission_rules_are_added_only_when_asked_and_removed_with_the_hooks() {
        let a = claude();
        let dir = crate::testutil::temp_dir("setup-allow-commands");
        let file = settings_file(a, &dir);
        std::fs::write(&file, r#"{"permissions":{"allow":["Bash(ls)"]}}"#).unwrap();
        let read = || -> Vec<String> {
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            v["permissions"]["allow"]
                .as_array()
                .map(|l| l.iter().map(|r| r.as_str().unwrap().to_owned()).collect())
                .unwrap_or_default()
        };
        let opts = |allow_commands, remove| Opts {
            no_skill: true,
            allow_commands,
            remove,
            ..Opts::default()
        };

        // A plain setup leaves them out, the commit's included.
        write_setup_in(a, &dir, opts(false, false), "approbo hook").unwrap();
        assert_eq!(read(), ["Bash(ls)"]);

        // Asked for: one rule per command, for the hook's binary.
        write_setup_in(a, &dir, opts(true, false), "approbo hook").unwrap();
        let rules = read();
        assert!(
            rules.contains(&"Bash(approbo hook --commit *)".to_owned()),
            "{rules:?}"
        );
        for c in AGENT_COMMANDS {
            assert!(rules.contains(&format!("Bash(approbo {c} *)")), "{rules:?}");
        }
        assert_eq!(rules.len(), 2 + AGENT_COMMANDS.len());

        // Setting up again without the flag keeps them; with it, for a binary that
        // moved, they follow the binary.
        write_setup_in(a, &dir, opts(false, false), "approbo hook").unwrap();
        assert_eq!(read(), rules);
        write_setup_in(a, &dir, opts(true, false), "/opt/approbo hook").unwrap();
        let moved = read();
        assert!(
            moved.contains(&"Bash(/opt/approbo resolve *)".to_owned()),
            "{moved:?}"
        );
        assert!(
            moved.contains(&"Bash(/opt/approbo hook --commit *)".to_owned()),
            "{moved:?}"
        );
        assert!(
            !moved.iter().any(|r| r.starts_with("Bash(approbo ")),
            "{moved:?}"
        );

        // Removing approbo takes them out too, and leaves the user's own rule.
        write_setup_in(a, &dir, opts(false, true), "/opt/approbo hook").unwrap();
        assert_eq!(read(), ["Bash(ls)"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_approbos_own_command_rules_are_recognized() {
        let a = claude();
        assert!(is_command_rule(a, "Bash(approbo status *)"));
        assert!(is_command_rule(
            a,
            "Bash(/home/me/.cargo/bin/approbo note *)"
        ));
        assert!(!is_command_rule(a, "Bash(approbo hook --commit *)"));
        assert!(!is_command_rule(a, "Bash(approbo setup *)"));
        assert!(!is_command_rule(a, "Bash(rm note *)"));
        // An agent without a permission list gets none.
        let codex = agents::get("codex").unwrap();
        assert!(command_rules(codex, "approbo hook").is_empty());
        let mut s = json!({});
        assert!(!edit_command_permissions(
            codex,
            &mut s,
            "approbo hook",
            false
        ));
        assert_eq!(s, json!({}));
    }

    #[test]
    fn removing_everything_leaves_no_empty_hooks() {
        let a = claude();
        let mut s = json!({});
        edit_settings(a, &mut s, "approbo hook", false);
        edit_settings(a, &mut s, "approbo hook", true);
        assert_eq!(s, json!({}));
    }

    #[test]
    fn remove_cleans_approbo_hooks_from_any_event_not_just_current_install_events() {
        let a = claude();
        let mut s = json!({
            "hooks": {
                "Notification": [
                    { "hooks": [{ "type": "command", "command": "approbo hook" }] }
                ],
                "LegacyEvent": [
                    { "hooks": [
                        { "type": "command", "command": "/opt/approbo hook" },
                        { "type": "command", "command": "keep-me" }
                    ] }
                ]
            }
        });
        assert!(runs_our_hook(a, &s.to_string()));
        assert!(edit_settings(a, &mut s, "approbo hook", true));
        assert!(!runs_our_hook(a, &s.to_string()));
        assert_eq!(
            s,
            json!({
                "hooks": {
                    "LegacyEvent": [
                        { "hooks": [{ "type": "command", "command": "keep-me" }] }
                    ]
                }
            })
        );
    }

    #[test]
    fn write_setup_refuses_non_utf8_settings_without_overwriting() {
        let a = claude();
        let dir = crate::testutil::temp_dir("setup-non-utf8");
        let file = settings_file(a, &dir);
        let original = b"\xff\xfe{\"theme\":\"dark\"}";
        std::fs::write(&file, original).unwrap();

        let opts = Opts {
            no_skill: true,
            ..Opts::default()
        };
        let err = write_setup_in(a, &dir, opts, "approbo hook").unwrap_err();
        assert!(err.contains(&file.display().to_string()), "{err}");
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert!(!file.with_extension("json.bak-approbo").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirmation_treats_eof_as_abort_not_yes() {
        assert_eq!(read_confirmation(&mut &b""[..]), None);
        assert_eq!(read_confirmation(&mut &b"\n"[..]), Some(true));
        assert_eq!(read_confirmation(&mut &b"y\n"[..]), Some(true));
        assert_eq!(read_confirmation(&mut &b"YES\n"[..]), Some(true));
        assert_eq!(read_confirmation(&mut &b"n\n"[..]), Some(false));
    }

    #[test]
    fn resolve_home_ignores_empty_env_values() {
        assert_eq!(
            resolve_home(Some("".into()), Some("/fallback".into())),
            Some(PathBuf::from("/fallback"))
        );
        assert_eq!(resolve_home(Some("".into()), Some("".into())), None);
        assert_eq!(resolve_home(Some("".into()), None), None);
        assert_eq!(
            resolve_home(Some("/home/u".into()), Some("/fallback".into())),
            Some(PathBuf::from("/home/u"))
        );
    }

    #[test]
    fn edit_settings_strips_obsolete_events_and_splits_mismatched_shared_matcher_groups() {
        let a = claude();
        let mut s = json!({
            "hooks": {
                "Notification": [
                    { "hooks": [{ "type": "command", "command": "approbo hook" }] }
                ],
                "LegacyEvent": [
                    { "hooks": [
                        { "type": "command", "command": "/old/approbo hook" },
                        { "type": "command", "command": "keep-me" }
                    ] }
                ],
                "PreToolUse": [
                    {
                        "matcher": "Read",
                        "hooks": [
                            { "type": "command", "command": "/old/approbo hook", "timeout": 10 },
                            { "type": "command", "command": "audit-read" }
                        ]
                    }
                ],
                "Stop": [
                    {
                        "matcher": "CustomStop",
                        "hooks": [
                            { "type": "command", "command": "approbo hook" },
                            { "type": "command", "command": "notify-done" }
                        ]
                    }
                ]
            }
        });
        assert!(edit_settings(a, &mut s, "approbo hook", false));
        assert!(s["hooks"].get("Notification").is_none());
        assert_eq!(
            s["hooks"]["LegacyEvent"],
            json!([{ "hooks": [{ "type": "command", "command": "keep-me" }] }])
        );
        assert_eq!(
            s["hooks"]["PreToolUse"],
            json!([
                {
                    "matcher": "Read",
                    "hooks": [{ "type": "command", "command": "audit-read" }]
                },
                {
                    "matcher": "Edit|Write|MultiEdit|NotebookEdit|Bash",
                    "hooks": [{ "type": "command", "command": "approbo hook", "timeout": 30 }]
                }
            ])
        );
        assert_eq!(
            s["hooks"]["Stop"],
            json!([
                {
                    "matcher": "CustomStop",
                    "hooks": [{ "type": "command", "command": "notify-done" }]
                },
                {
                    "hooks": [{ "type": "command", "command": "approbo hook", "timeout": 86_400 }]
                }
            ])
        );
        assert!(!edit_settings(a, &mut s, "approbo hook", false));
    }

    #[test]
    fn refresh_updates_stale_file_from_target_repo_regardless_of_cwd() {
        let repo = crate::testutil::repo("setup-refresh-target");
        let agent_dir = repo.join(".claude");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let settings = settings_file(claude(), &agent_dir);
        std::fs::write(
            &settings,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"/opt/approbo hook"}]}]}}"#,
        )
        .unwrap();
        let skill = skill_path(claude(), &agent_dir).unwrap();
        crate::store::write_atomic(&skill, "old skill").unwrap();

        // git reports the repo in its canonical form, which on Windows can differ from
        // the temp path (8.3 short names, `/` separators).
        let canonical = |p: &Path| crate::hook_session::normalize_path(p);
        let target_stale = stale_for(Some(&repo))
            .into_iter()
            .find(|s| canonical(&s.file) == canonical(&settings))
            .expect("target repo settings should be reported stale");
        assert!(target_stale.project);
        assert!(target_stale.skill);

        refresh(&[target_stale]).unwrap();

        let updated = std::fs::read_to_string(&settings).unwrap();
        assert!(updated.contains("UserPromptSubmit"), "{updated}");
        assert!(updated.contains("/opt/approbo hook"), "{updated}");
        assert_eq!(std::fs::read_to_string(&skill).unwrap(), SKILL);
        assert!(
            stale_for(Some(&repo))
                .into_iter()
                .all(|s| s.file != settings)
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
