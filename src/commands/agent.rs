// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo agent`: what an agent pack makes of a hook's input, and what it
//! prints back, without running a hook. For writing and testing agent packs;
//! `tests/agents.rs` drives the built-in ones through it.

use crate::agents::{self, Agent, Event, Tool};
use clap::{Args, Subcommand};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

/// Options for `approbo agent`.
#[derive(Args, Debug)]
#[command(about = "Inspect what an agent pack reads from a hook's input and what it replies")]
pub struct AgentArgs {
    /// Agent pack to use (default: claude; built-in or from a plugin)
    #[arg(long, value_name = "AGENT", global = true, add = clap_complete::engine::ArgValueCompleter::new(crate::complete_agents))]
    pub agent: Option<String>,
    #[command(subcommand)]
    pub cmd: AgentCommand,
}

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// Print what approbo reads from a hook's JSON input on stdin, as JSON
    Read,
    /// Print what approbo replies to the agent
    #[command(subcommand)]
    Reply(ReplyCommand),
    /// Print the approbo arguments the hook would run for the agent instead of shell
    /// COMMAND, as a JSON array (null: the agent runs it)
    Relay {
        /// The shell command, as the agent would run it
        command: String,
    },
    /// Print the command that resumes an ended session, as a JSON array (null: none)
    Resume {
        /// The session's id
        session: String,
        /// The feedback the session resumes with
        message: String,
    },
    /// Print what the pack reads from transcript FILE (first prompt, last reply, turn), as JSON
    Transcript {
        /// Path to a JSONL transcript file
        file: PathBuf,
        /// Repository root for resolving edited file paths (default: .)
        #[arg(long, value_name = "DIR")]
        repo: Option<PathBuf>,
        /// Start byte offset in the transcript
        #[arg(long, value_name = "BYTES")]
        from: Option<u64>,
        /// End byte offset in the transcript
        #[arg(long, value_name = "BYTES")]
        to: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ReplyCommand {
    /// The reply that keeps the agent going with MESSAGE, when a review sends feedback
    Block { message: String },
    /// The reply that hands MESSAGE to the agent when the user sends a prompt
    Context { message: String },
    /// The reply that stops the agent running a command approbo ran for it, which
    /// printed MESSAGE; nothing when the pack relays nothing
    Relay { message: String },
    /// The reply when EVENT (prompt, pre_tool, post_tool, stop, end) needs no
    /// feedback; nothing when the pack prints nothing
    Allow {
        #[arg(value_parser = parse_event)]
        event: Event,
    },
}

fn parse_event(s: &str) -> Result<Event, String> {
    serde_json::from_value(serde_json::Value::String(s.to_owned()))
        .map_err(|_| "one of prompt, pre_tool, post_tool, stop, end".to_owned())
}

/// `approbo agent ARGS...`.
pub fn run(args: AgentArgs) -> ExitCode {
    let agent = match args.agent.as_deref() {
        None => agents::default(),
        Some(n) => match agents::get(n) {
            Some(a) => a,
            None => {
                eprintln!(
                    "approbo: no agent pack `{n}` (known: {})",
                    agents::names().join(", ")
                );
                return ExitCode::FAILURE;
            }
        },
    };
    match args.cmd {
        AgentCommand::Read => {
            let mut text = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut text) {
                eprintln!("approbo: {e}");
                return ExitCode::FAILURE;
            }
            match serde_json::from_str(&text) {
                Ok(v) => {
                    println!("{}", read(agent, &v));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("approbo: the input isn't JSON: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        AgentCommand::Reply(r) => {
            let out = match r {
                ReplyCommand::Block { message } => Some(agent.block_reply(&message)),
                ReplyCommand::Context { message } => Some(agent.context_reply(&message)),
                ReplyCommand::Allow { event } => agent.allow_reply(event),
                ReplyCommand::Relay { message } => agent.relay_reply(&message),
            };
            if let Some(out) = out {
                println!("{out}");
            }
            ExitCode::SUCCESS
        }
        AgentCommand::Relay { command } => {
            println!(
                "{}",
                serde_json::to_value(agent.relayed(&command)).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        AgentCommand::Resume { session, message } => {
            println!(
                "{}",
                serde_json::to_value(agent.resume_command(&session, &message)).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        AgentCommand::Transcript {
            file,
            repo,
            from,
            to,
        } => {
            let repo = repo
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."));
            let out = serde_json::json!({
                "first_prompt": agent.first_prompt(&file),
                "last_reply": agent.last_reply(&file, to),
                "turn": agent.turn(&file, &repo, from, to),
            });
            println!("{out}");
            ExitCode::SUCCESS
        }
    }
}

/// What `agent` reads from the hook input `v`, as one flat JSON object, or `null`
/// when approbo would ignore the input.
fn read(agent: &Agent, v: &serde_json::Value) -> serde_json::Value {
    let Some(h) = agent.read(v) else {
        return serde_json::Value::Null;
    };
    let (tool, file, command) = match h.tool {
        Tool::Edit(f) => ("edit", f, None),
        Tool::Shell(c) => ("shell", None, Some(c)),
        Tool::Other => ("other", None, None),
    };
    serde_json::json!({
        "event": h.event,
        "session": h.session,
        "cwd": h.cwd.to_string_lossy(),
        "transcript": h.transcript,
        "prompt": h.prompt,
        "tool": tool,
        "file": file,
        "command": command,
        "last_message": h.last_message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_flat() {
        let a = agents::get("claude").unwrap();
        let got = read(
            a,
            &json!({
                "hook_event_name": "PostToolUse", "session_id": "s", "cwd": "/r",
                "tool_name": "Bash", "tool_input": { "command": "ls" }
            }),
        );
        assert_eq!(got["event"], "post_tool");
        assert_eq!(got["tool"], "shell");
        assert_eq!(got["command"], "ls");
        assert_eq!(got["file"], serde_json::Value::Null);
        assert_eq!(read(a, &json!({})), serde_json::Value::Null);
        assert_eq!(parse_event("pre_tool"), Ok(Event::PreTool));
        assert!(parse_event("PreToolUse").is_err());
    }
}
