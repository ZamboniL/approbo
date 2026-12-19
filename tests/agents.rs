// SPDX-License-Identifier: GPL-3.0-or-later
//! The agent pack cases of `tests/agents/`, run against the built binary through
//! `approbo agent`, one test each: `cargo test --test agents claude/edit` runs one.
//!
//! An `[[input]]` pipes a hook's JSON to `approbo agent read` and compares what it
//! reads, a `[[reply]]` goes to `approbo agent reply` and a `[[resume]]` to
//! `approbo agent resume`. See tests/agents/README.md for the format.

use libtest_mimic::{Arguments, Failed, Trial};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A file of `tests/agents/`: one agent pack's cases.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentCases {
    agent: String,
    #[serde(default, rename = "input")]
    inputs: Vec<InputCase>,
    #[serde(default, rename = "reply")]
    replies: Vec<ReplyCase>,
    #[serde(default)]
    resume: Vec<ResumeCase>,
    #[serde(default)]
    relay: Vec<RelayCase>,
}

/// A shell command the agent runs, and the approbo arguments the hook runs for it
/// instead; `[]` when the agent runs it itself.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayCase {
    run: String,
    want: Vec<String>,
}

/// A hook's JSON input, and what approbo should read from it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InputCase {
    name: String,
    json: String,
    /// The fields to check; `""` is a field the input doesn't have.
    #[serde(default)]
    want: BTreeMap<String, String>,
    /// approbo ignores the input: no session, or an event the pack doesn't map.
    #[serde(default)]
    ignored: bool,
}

/// What approbo prints back to the agent.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyCase {
    /// `block`, `context`, `allow` or `relay`.
    kind: String,
    /// The feedback for `block` and `context`, the command's output for `relay`.
    #[serde(default)]
    message: String,
    /// The event, for `allow`.
    #[serde(default)]
    event: String,
    /// Exactly what approbo prints, without the final newline; `""` for nothing.
    want: String,
}

/// The command that resumes an ended session; `[]` when the pack can't.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeCase {
    session: String,
    message: String,
    want: Vec<String>,
}

const FIELDS: &[&str] = &[
    "event",
    "session",
    "cwd",
    "transcript",
    "prompt",
    "tool",
    "file",
    "command",
    "last_message",
];

fn main() {
    let args = Arguments::from_args();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agents");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    let mut trials = Vec::new();
    for p in files {
        let shown = p.file_name().unwrap().to_string_lossy().into_owned();
        let set: AgentCases = toml::from_str(&std::fs::read_to_string(&p).unwrap())
            .unwrap_or_else(|e| panic!("{shown}: {e}"));
        let agent = set.agent;
        for c in set.inputs {
            let a = agent.clone();
            trials.push(Trial::test(format!("{agent}/{}", c.name), move || {
                input(&a, &c)
            }));
        }
        for (i, c) in set.replies.into_iter().enumerate() {
            let a = agent.clone();
            let name = if c.kind == "allow" {
                format!("{agent}/reply allow {}", c.event)
            } else {
                format!("{agent}/reply {} {}", c.kind, i + 1)
            };
            trials.push(Trial::test(name, move || {
                let mut args = vec!["reply", c.kind.as_str(), "--"];
                args.push(if c.kind == "allow" {
                    &c.event
                } else {
                    &c.message
                });
                let got = approbo(&a, &args, "")?;
                check(&c.want, got.strip_suffix('\n').unwrap_or(&got))
            }));
        }
        for c in set.relay {
            let a = agent.clone();
            trials.push(Trial::test(format!("{agent}/relay {}", c.run), move || {
                let got = approbo(&a, &["relay", "--", &c.run], "")?;
                let got: Option<Vec<String>> = serde_json::from_str(&got)?;
                check(
                    &format!("{:?}", c.want),
                    &format!("{:?}", got.unwrap_or_default()),
                )
            }));
        }
        for c in set.resume {
            let a = agent.clone();
            trials.push(Trial::test(
                format!("{agent}/resume {}", c.session),
                move || {
                    let got = approbo(&a, &["resume", "--", &c.session, &c.message], "")?;
                    let got: Option<Vec<String>> = serde_json::from_str(&got)?;
                    check(
                        &format!("{:?}", c.want),
                        &format!("{:?}", got.unwrap_or_default()),
                    )
                },
            ));
        }
    }
    trials.push(Trial::test("plugin/installs an agent pack", plugin));
    trials.push(Trial::test(
        "cli/positional_args_starting_with_dash",
        positional_dash_args,
    ));
    libtest_mimic::run(&args, trials).exit();
}

/// Positional TOML strings starting with `-` must be passed after `--` so clap
/// treats them as positional arguments rather than flags.
fn positional_dash_args() -> Result<(), Failed> {
    let reply = approbo("claude", &["reply", "block", "--", "--flag-like-msg"], "")?;
    let v: serde_json::Value = serde_json::from_str(&reply)?;
    check("--flag-like-msg", v["reason"].as_str().unwrap_or(""))?;

    let resume = approbo("claude", &["resume", "--", "--sess-id", "--msg-body"], "")?;
    let argv: Option<Vec<String>> = serde_json::from_str(&resume)?;
    let argv = argv.ok_or("expected claude resume command")?;
    if !argv.iter().any(|s| s == "--sess-id") || !argv.iter().any(|s| s == "--msg-body") {
        return Err(format!("missing dash args in resume argv: {argv:?}").into());
    }
    Ok(())
}

/// An agent pack in a plugin of the config dir is one approbo can use, by name.
fn plugin() -> Result<(), Failed> {
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agents-plugin");
    let _ = std::fs::remove_dir_all(&home);
    let dir = home.join("config/approbo/plugins/mine");
    std::fs::create_dir_all(dir.join("agents"))?;
    std::fs::write(dir.join("plugin.toml"), "version = 1\nname = \"mine\"\n")?;
    let pack = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agents/claude.toml"),
    )?
    .replace("name = \"claude\"", "name = \"mine\"")
    .replace("\"/session_id\"", "\"/sid\"");
    std::fs::write(dir.join("agents/mine.toml"), pack)?;
    let out = run(
        &home,
        &["agent", "--agent", "mine", "read"],
        r#"{"hook_event_name":"Stop","sid":"s9"}"#,
    )?;
    let got: serde_json::Value = serde_json::from_str(&out)?;
    check("s9", got["session"].as_str().unwrap_or(""))?;
    let listed = run(&home, &["plugins"], "")?;
    if !listed.contains("agent mine (Claude Code)") {
        return Err(format!("approbo plugins doesn't list the agent:\n{listed}").into());
    }
    // A plugin pack can also declare its own `[transcript]` format without touching approbo's source.
    let custom_pack = format!(
        "{}\n[transcript]\nkind = \"/k\"\nprompt_kind = \"in\"\nprompt = \"/msg\"\nassistant_kind = \"out\"\nreply = \"/msg\"\ntool_calls = \"/tools\"\ntool_name = \"/name\"\ntool_command = \"/cmd\"\nresult_kind = \"res\"\nresult_output = \"/text\"\nresult_error = \"/err\"\n",
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agents/claude.toml"),
        )?
        .replace("name = \"claude\"", "name = \"mine\"")
        .replace("transcript = \"claude-jsonl\"", "")
    );
    std::fs::write(dir.join("agents/mine.toml"), custom_pack)?;
    let tf = home.join("sample.jsonl");
    std::fs::write(
        &tf,
        [
            r#"{"k":"in","msg":"Check build"}"#,
            r#"{"k":"out","tools":[{"name":"Bash","cmd":"cargo test"}]}"#,
            r#"{"k":"res","text":"ok","err":false}"#,
            r#"{"k":"out","msg":"All green."}"#,
        ]
        .join("\n"),
    )?;
    let out = run(
        &home,
        &[
            "agent",
            "--agent",
            "mine",
            "transcript",
            tf.to_str().unwrap(),
            "--repo",
            home.to_str().unwrap(),
        ],
        "",
    )?;
    let parsed: serde_json::Value = serde_json::from_str(&out)?;
    check("Check build", parsed["first_prompt"].as_str().unwrap_or(""))?;
    check("All green.", parsed["last_reply"].as_str().unwrap_or(""))?;
    check(
        "cargo test",
        parsed["turn"]["commands"][0]["command"]
            .as_str()
            .unwrap_or(""),
    )?;
    Ok(())
}

/// Pipe the input of `c` to `approbo agent read` and compare what it read.
fn input(agent: &str, c: &InputCase) -> Result<(), Failed> {
    let out = approbo(agent, &["read"], &c.json)?;
    let got: serde_json::Value = serde_json::from_str(&out)?;
    if c.ignored {
        return check("null", &got.to_string());
    }
    if got.is_null() {
        return Err("approbo ignored the input".into());
    }
    let mut problems = Vec::new();
    for (k, want) in &c.want {
        if !FIELDS.contains(&k.as_str()) {
            problems.push(format!(
                "unknown field `{k}` (fields: {})",
                FIELDS.join(", ")
            ));
            continue;
        }
        let have = got[k].as_str().unwrap_or("");
        if have != want {
            problems.push(format!("{k}: want {want:?}, got {have:?}"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n").into())
    }
}

fn check(want: &str, got: &str) -> Result<(), Failed> {
    if want == got {
        Ok(())
    } else {
        Err(format!("want {want}, got {got}").into())
    }
}

/// Run `approbo agent --agent AGENT ARGS` with `stdin` piped in, away from the
/// user's config (and so their plugins). Returns what it printed.
fn approbo(agent: &str, args: &[&str], stdin: &str) -> Result<String, Failed> {
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agents-home");
    let mut all = vec!["agent", "--agent", agent];
    all.extend(args);
    run(&home, &all, stdin)
}

/// Run approbo with `home` as its home and config dir's parent.
fn run(home: &Path, args: &[&str], stdin: &str) -> Result<String, Failed> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_approbo"));
    cmd.args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("APPDATA", home.join("config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    {
        use std::io::Write;
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(stdin.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(format!(
            "approbo agent {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
