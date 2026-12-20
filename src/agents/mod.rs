// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent packs: how approbo talks to one coding agent.
//!
//! A pack is a TOML file, like a language pack ([`crate::packs`]). It says:
//!
//! - where the values approbo needs are in a hook's JSON input (`[input]`, as JSON
//!   pointers);
//! - which of the agent's hook events does what (`[events]`): open a turn
//!   (`prompt`), snapshot before a tool runs (`pre_tool`), diff after one
//!   (`post_tool`), open the review (`stop`), end the session (`end`);
//! - which tools write a named file and which run shell commands (`[tools]`);
//! - what approbo prints back to the agent (`[reply]`), as text or a JSON value,
//!   with `{message}` standing for the feedback;
//! - how to resume an ended session with the feedback (`[resume]`);
//! - which of approbo's own commands the hook runs for the agent, outside a
//!   sandbox that keeps the agent from writing to `.git` (`[relay]`);
//! - where `approbo setup` installs the hooks, the skill and the commit
//!   permission (`[install]`);
//! - how to read the agent's transcript (`transcript`), and which environment
//!   variable means a command runs inside the agent, and which holds its session
//!   id (`author`).
//!
//! Everything the hooks do between those edges ([`crate::hook_session`], the
//! review, the feedback message) is the same for every agent, so supporting one
//! is a pack, not conditions in the code. The built-in packs are compiled in from
//! this directory.

use crate::turn::TurnInfo;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The pack format this build reads.
const VERSION: u32 = 1;

const BUILTIN: &[(&str, &str)] = &[
    ("claude", include_str!("claude.toml")),
    ("antigravity", include_str!("antigravity.toml")),
    ("codex", include_str!("codex.toml")),
];

/// The agent approbo talks to when nothing says otherwise.
const DEFAULT: &str = "claude";

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }
    }
}

/// JSON pointers to one value, tried in order.
#[derive(Debug, Default)]
struct Pointers(Vec<String>);

impl Pointers {
    fn from(v: Option<OneOrMany>, what: &str, origin: &str) -> Result<Pointers, String> {
        let list = v.map(OneOrMany::into_vec).unwrap_or_default();
        if let Some(bad) = list.iter().find(|p| !p.starts_with('/')) {
            return Err(format!(
                "{origin}: {what}: `{bad}` is not a JSON pointer (they start with /)"
            ));
        }
        Ok(Pointers(list))
    }

    /// The first of the pointers whose value is a non-empty string.
    fn str<'a>(&self, v: &'a serde_json::Value) -> Option<&'a str> {
        self.0
            .iter()
            .find_map(|p| v.pointer(p)?.as_str().filter(|s| !s.trim().is_empty()))
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct InputFile {
    event: Option<OneOrMany>,
    session: Option<OneOrMany>,
    cwd: Option<OneOrMany>,
    transcript: Option<OneOrMany>,
    prompt: Option<OneOrMany>,
    tool: Option<OneOrMany>,
    file_path: Option<OneOrMany>,
    command: Option<OneOrMany>,
    last_message: Option<OneOrMany>,
}

#[derive(Debug, Default)]
struct Input {
    event: Pointers,
    session: Pointers,
    cwd: Pointers,
    transcript: Pointers,
    prompt: Pointers,
    tool: Pointers,
    file_path: Pointers,
    command: Pointers,
    last_message: Pointers,
}

/// What approbo does on one of the agent's hook events.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// The user sent a prompt: open a turn, hand over feedback that's waiting.
    Prompt,
    /// A tool is about to run: snapshot what it may change.
    PreTool,
    /// A tool ran: diff what a shell command changed.
    PostTool,
    /// The agent finished its turn: open the review.
    Stop,
    /// The session ended.
    End,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ToolsFile {
    #[serde(default)]
    edit: Vec<String>,
    #[serde(default)]
    shell: Vec<String>,
}

/// What a hook says about the tool it's for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tool {
    /// A tool that writes one file, and the file when the input names it.
    Edit(Option<String>),
    /// A shell command, which may change anything.
    Shell(String),
    /// Some other tool, or no tool.
    Other,
}

/// What approbo prints back: text, or a JSON value. `{message}` in it (in any
/// string of the JSON) is the feedback.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Template {
    Text(String),
    Json(serde_json::Value),
}

impl Template {
    fn render(&self, message: &str) -> String {
        let vars = [("message", message)];
        match self {
            Template::Text(t) => fill(t, &vars),
            Template::Json(v) => fill_json(v, &vars).to_string(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyFile {
    context: Template,
    block: Template,
    #[serde(default)]
    allow_prompt: Option<Template>,
    #[serde(default)]
    allow_pre_tool: Option<Template>,
    #[serde(default)]
    allow_post_tool: Option<Template>,
    #[serde(default)]
    allow_stop: Option<Template>,
    #[serde(default)]
    allow_end: Option<Template>,
}

/// One of approbo's own commands the hook can run for the agent.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Relayed {
    /// `approbo note ...`, which writes `.git/approbo/notes.json`.
    Note,
    /// `approbo hook --commit ...`, which commits.
    Commit,
    /// `approbo resolve ...`, which writes the session's state in approbo's
    /// config directory.
    Resolve,
    /// `approbo status ...`, which locks the session's state to read it.
    Status,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayFile {
    commands: Vec<Relayed>,
    /// Printed on `pre_tool` instead of the allow reply, so the agent doesn't run
    /// the command itself. `{message}` is what the command printed.
    reply: Template,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeFile {
    command: Vec<String>,
}

/// How the agent's settings file lists its hooks.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// `{"hooks": {EVENT: [{"matcher": M, "hooks": [{"type": "command", ...}]}]}}`,
    /// with allowed commands in `permissions.allow`.
    MatcherGroups,
    /// `{"approbo": {EVENT: [...]}}`, where events with a `matcher` are grouped
    /// (`[{"matcher": M, "hooks": [...]}]`) and events without one are flat
    /// (`[{"type": "command", ...}]`).
    NamedHook,
}

/// One hook `approbo setup` installs.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InstallHook {
    /// The agent's event name.
    pub event: String,
    /// Which tools it runs for, in the agent's matcher syntax.
    #[serde(default)]
    pub matcher: Option<String>,
    /// Seconds the agent waits for the hook.
    pub timeout: u64,
}

/// Where and how `approbo setup` connects approbo to the agent.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub layout: Layout,
    /// The agent's directory for one user; `~/` is the home directory.
    pub user_dir: String,
    /// The agent's directory inside a repository, relative to its root.
    pub project_dir: String,
    /// The settings file in either directory.
    pub settings: String,
    /// Other settings files there that setup doesn't write but may run the hook.
    #[serde(default)]
    pub other_settings: Vec<String>,
    /// Where the skill goes, relative to the directory. Unset: no skill.
    #[serde(default)]
    pub skill: Option<String>,
    /// The rule that allows `approbo hook --commit`; `{bin}` is the binary.
    /// Unset: the agent asks before each commit.
    #[serde(default)]
    pub permission: Option<String>,
    /// The rule that allows one of approbo's agent commands (`note`, `resolve`,
    /// ...), added only when the user asks for it (`setup --allow-commands`);
    /// `{bin}` is the binary and `{command}` the command. Unset: the agent asks
    /// before each.
    #[serde(default)]
    pub command_permission: Option<String>,
    pub hooks: Vec<InstallHook>,
}

/// Built-in transcript preset name.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum TranscriptPreset {
    #[default]
    None,
    ClaudeJsonl,
}

/// Declarative `[transcript]` table in an agent pack TOML.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct JsonlTranscriptFile {
    kind: Option<OneOrMany>,
    #[serde(default)]
    prompt_kind: Option<OneOrMany>,
    #[serde(default)]
    prompt: Option<OneOrMany>,
    #[serde(default)]
    prompt_tag: Option<String>,
    #[serde(default)]
    assistant_kind: Option<OneOrMany>,
    #[serde(default)]
    reply: Option<OneOrMany>,
    #[serde(default)]
    tool_calls: Option<OneOrMany>,
    #[serde(default)]
    tool_name: Option<OneOrMany>,
    #[serde(default)]
    tool_id: Option<OneOrMany>,
    #[serde(default)]
    tool_file: Option<OneOrMany>,
    #[serde(default)]
    tool_command: Option<OneOrMany>,
    #[serde(default)]
    subagent_tools: Vec<String>,
    #[serde(default)]
    subagent_name: Option<OneOrMany>,
    #[serde(default)]
    result_kind: Option<OneOrMany>,
    #[serde(default)]
    result_id: Option<OneOrMany>,
    #[serde(default)]
    result_output: Option<OneOrMany>,
    #[serde(default)]
    result_error: Option<OneOrMany>,
    #[serde(default)]
    result_exit_code: Option<String>,
}

/// `transcript` in an agent pack: either a preset name (`"none"`, `"claude-jsonl"`)
/// or a declarative `[transcript]` table for a JSONL format.
#[derive(Deserialize)]
#[serde(untagged)]
enum TranscriptFile {
    Preset(TranscriptPreset),
    Spec(Box<JsonlTranscriptFile>),
}

impl Default for TranscriptFile {
    fn default() -> Self {
        TranscriptFile::Preset(TranscriptPreset::None)
    }
}

/// How to read the agent's transcript.
#[derive(Debug, Default)]
pub enum Transcript {
    /// Not read: no turn panel, and the last reply only from the hook input.
    #[default]
    None,
    /// Claude Code's JSONL transcript ([`crate::turn`], [`crate::session`]).
    ClaudeJsonl,
    /// Declarative JSONL transcript described by `[transcript]` in the pack.
    Jsonl(Box<crate::turn::JsonlSpec>),
}

fn parse_transcript(origin: &str, t: TranscriptFile) -> Result<Transcript, String> {
    match t {
        TranscriptFile::Preset(TranscriptPreset::None) => Ok(Transcript::None),
        TranscriptFile::Preset(TranscriptPreset::ClaudeJsonl) => Ok(Transcript::ClaudeJsonl),
        TranscriptFile::Spec(s) => {
            let ptr = |v, what: &str| {
                Pointers::from(v, &format!("transcript.{what}"), origin).map(|p| p.0)
            };
            let kind = ptr(s.kind, "kind")?;
            if kind.is_empty() {
                return Err(format!("{origin}: transcript.kind is missing"));
            }
            let result_exit_code = match s.result_exit_code {
                Some(pat) => {
                    let re = regex::Regex::new(&pat)
                        .map_err(|e| format!("{origin}: transcript.result_exit_code: {e}"))?;
                    if re.captures_len() < 2 {
                        return Err(format!(
                            "{origin}: transcript.result_exit_code must have a capture group for the exit code"
                        ));
                    }
                    Some(re)
                }
                None => None,
            };
            let list = |v: Option<OneOrMany>| v.map(OneOrMany::into_vec).unwrap_or_default();
            Ok(Transcript::Jsonl(Box::new(crate::turn::JsonlSpec {
                kind,
                prompt_kind: list(s.prompt_kind),
                prompt: ptr(s.prompt, "prompt")?,
                prompt_tag: s.prompt_tag,
                assistant_kind: list(s.assistant_kind),
                reply: ptr(s.reply, "reply")?,
                tool_calls: ptr(s.tool_calls, "tool_calls")?,
                tool_name: ptr(s.tool_name, "tool_name")?,
                tool_id: ptr(s.tool_id, "tool_id")?,
                tool_file: ptr(s.tool_file, "tool_file")?,
                tool_command: ptr(s.tool_command, "tool_command")?,
                subagent_tools: s.subagent_tools,
                subagent_name: ptr(s.subagent_name, "subagent_name")?,
                result_kind: list(s.result_kind),
                result_id: ptr(s.result_id, "result_id")?,
                result_output: ptr(s.result_output, "result_output")?,
                result_error: ptr(s.result_error, "result_error")?,
                result_exit_code,
            })))
        }
    }
}

/// Who signs `approbo note` inside the agent.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    /// Set in the environment of commands the agent runs.
    pub env: String,
    pub name: String,
    /// The variable holding the agent's session id (the one its hooks send), so
    /// `approbo note` can tell which session's review a note belongs to.
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentFile {
    version: u32,
    name: String,
    display: String,
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    transcript: TranscriptFile,
    #[serde(default)]
    input: InputFile,
    events: HashMap<String, Event>,
    #[serde(default)]
    tools: ToolsFile,
    reply: ReplyFile,
    #[serde(default)]
    resume: Option<ResumeFile>,
    #[serde(default)]
    relay: Option<RelayFile>,
    install: Install,
}

/// One agent approbo can work with.
#[derive(Debug)]
pub struct Agent {
    /// The pack's name, stored with each session.
    pub name: String,
    /// The agent's name for people: "Claude Code".
    pub display: String,
    pub author: Option<Author>,
    pub transcript: Transcript,
    input: Input,
    events: HashMap<String, Event>,
    edit_tools: Vec<String>,
    shell_tools: Vec<String>,
    context: Template,
    block: Template,
    allow_prompt: Option<Template>,
    allow_pre_tool: Option<Template>,
    allow_post_tool: Option<Template>,
    allow_stop: Option<Template>,
    allow_end: Option<Template>,
    resume: Vec<String>,
    relay: Vec<Relayed>,
    relay_reply: Option<Template>,
    pub install: Install,
}

/// What one hook call says, in approbo's terms.
#[derive(Debug, PartialEq, Eq)]
pub struct HookInput {
    pub event: Event,
    pub session: String,
    /// The session's working directory (this process's when the input has none).
    pub cwd: PathBuf,
    pub transcript: Option<String>,
    /// The user's prompt, on [`Event::Prompt`].
    pub prompt: String,
    pub tool: Tool,
    /// The agent's last reply, when the input carries it.
    pub last_message: Option<String>,
}

/// Read an agent pack from its TOML text. `origin` names it in errors.
pub fn parse(origin: &str, text: &str) -> Result<Agent, String> {
    let f: AgentFile = toml::from_str(text).map_err(|e| format!("{origin}: {e}"))?;
    if f.version != VERSION {
        return Err(format!(
            "{origin}: agent pack version {} (this approbo reads version {VERSION})",
            f.version
        ));
    }
    if f.name.is_empty() || f.name.chars().any(char::is_whitespace) {
        return Err(format!(
            "{origin}: agent `name` must be non-empty and contain no whitespace"
        ));
    }
    let i = f.input;
    let p = |v, what| Pointers::from(v, &format!("input.{what}"), origin);
    let input = Input {
        event: p(i.event, "event")?,
        session: p(i.session, "session")?,
        cwd: p(i.cwd, "cwd")?,
        transcript: p(i.transcript, "transcript")?,
        prompt: p(i.prompt, "prompt")?,
        tool: p(i.tool, "tool")?,
        file_path: p(i.file_path, "file_path")?,
        command: p(i.command, "command")?,
        last_message: p(i.last_message, "last_message")?,
    };
    if input.session.0.is_empty() {
        return Err(format!("{origin}: input.session is missing"));
    }
    let transcript = parse_transcript(origin, f.transcript)?;
    let resume = f.resume.map(|r| r.command).unwrap_or_default();
    let (relay, relay_reply) = match f.relay {
        Some(r) => (r.commands, Some(r.reply)),
        None => (Vec::new(), None),
    };
    Ok(Agent {
        name: f.name,
        display: f.display,
        author: f.author,
        transcript,
        input,
        events: f.events,
        edit_tools: f.tools.edit,
        shell_tools: f.tools.shell,
        context: f.reply.context,
        block: f.reply.block,
        allow_prompt: f.reply.allow_prompt,
        allow_pre_tool: f.reply.allow_pre_tool,
        allow_post_tool: f.reply.allow_post_tool,
        allow_stop: f.reply.allow_stop,
        allow_end: f.reply.allow_end,
        resume,
        relay,
        relay_reply,
        install: f.install,
    })
}

impl Agent {
    /// What the hook input `v` says, or `None` when it names no session or is for
    /// an event approbo doesn't handle.
    pub fn read(&self, v: &serde_json::Value) -> Option<HookInput> {
        let i = &self.input;
        let session = i.session.str(v)?.to_owned();
        let name = i.event.str(v);
        let event = name
            .and_then(|n| self.events.get(n))
            .or_else(|| self.events.get("*"))
            .copied()?;
        let cwd = i
            .cwd
            .str(v)
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let tool = match i.tool.str(v) {
            Some(t) if self.edit_tools.iter().any(|e| e == t) => {
                Tool::Edit(i.file_path.str(v).map(String::from))
            }
            Some(t) if self.shell_tools.iter().any(|s| s == t) => {
                Tool::Shell(i.command.str(v).unwrap_or("").to_owned())
            }
            _ => Tool::Other,
        };
        Some(HookInput {
            event,
            session,
            cwd,
            transcript: i.transcript.str(v).map(String::from),
            prompt: i.prompt.str(v).unwrap_or("").to_owned(),
            tool,
            last_message: i.last_message.str(v).map(String::from),
        })
    }

    /// What to print on [`Event::Prompt`] to hand `message` to the agent.
    pub fn context_reply(&self, message: &str) -> String {
        self.context.render(message)
    }

    /// What to print on [`Event::Stop`] so the agent carries on with `message`.
    pub fn block_reply(&self, message: &str) -> String {
        self.block.render(message)
    }

    /// What to print when `event` finishes without blocking or injecting
    /// feedback. `None` means print nothing.
    pub fn allow_reply(&self, event: Event) -> Option<String> {
        let tmpl = match event {
            Event::Prompt => self.allow_prompt.as_ref(),
            Event::PreTool => self.allow_pre_tool.as_ref(),
            Event::PostTool => self.allow_post_tool.as_ref(),
            Event::Stop => self.allow_stop.as_ref(),
            Event::End => self.allow_end.as_ref(),
        }?;
        Some(tmpl.render(""))
    }

    /// Which [`Event`] the raw hook JSON `v` is for, even if it has no session.
    pub fn event_of(&self, v: &serde_json::Value) -> Option<Event> {
        self.input
            .event
            .str(v)
            .and_then(|n| self.events.get(n))
            .or_else(|| self.events.get("*"))
            .copied()
    }

    /// The arguments to run approbo with for the agent, when shell `command` is one
    /// of the commands the pack relays: a single approbo command, with nothing
    /// chained, piped, redirected or expanded. `None` lets the agent run it.
    pub fn relayed(&self, command: &str) -> Option<Vec<String>> {
        self.relayed_for(command, cfg!(windows))
    }

    fn relayed_for(&self, command: &str, windows: bool) -> Option<Vec<String>> {
        let mut words = split_plain_for(command, windows)?.into_iter();
        let bin = words.next()?;
        let name = binary_name(&bin, windows)?;
        if name != "approbo" && name != "approbo.exe" {
            return None;
        }
        let args: Vec<String> = words.collect();
        let kind = match args.first()?.as_str() {
            // `--stdin` reads notes from a pipe, which a relayed command doesn't have.
            "note" if !args.iter().any(|a| a == "--stdin") => Relayed::Note,
            "hook" if args.iter().any(|a| a == "--commit") => Relayed::Commit,
            "resolve" => Relayed::Resolve,
            "status" => Relayed::Status,
            _ => return None,
        };
        self.relay.contains(&kind).then_some(args)
    }

    /// What to print on [`Event::PreTool`] after running a relayed command that
    /// printed `message`.
    pub fn relay_reply(&self, message: &str) -> Option<String> {
        Some(self.relay_reply.as_ref()?.render(message))
    }

    /// The command that resumes ended session `session` with `message` as its
    /// next prompt; `None` when the agent can't be resumed from outside.
    pub fn resume_command(&self, session: &str, message: &str) -> Option<Vec<String>> {
        if self.resume.is_empty() {
            return None;
        }
        let vars = [("session", session), ("message", message)];
        Some(self.resume.iter().map(|a| fill(a, &vars)).collect())
    }

    /// The agent's last reply, up to byte `to` of the transcript.
    pub fn last_reply(&self, path: &Path, to: Option<u64>) -> Option<String> {
        match &self.transcript {
            Transcript::None => None,
            Transcript::ClaudeJsonl => crate::session::last_reply(path, to),
            Transcript::Jsonl(spec) => crate::turn::last_reply_jsonl(spec, path, to),
        }
    }

    /// The session's first prompt, from its transcript.
    pub fn first_prompt(&self, path: &Path) -> Option<String> {
        match &self.transcript {
            Transcript::None => None,
            Transcript::ClaudeJsonl => crate::session::first_prompt(path),
            Transcript::Jsonl(spec) => crate::turn::first_prompt_jsonl(spec, path),
        }
    }

    /// What the turn between bytes `from` and `to` did, for the turn panel.
    pub fn turn(
        &self,
        path: &Path,
        repo: &Path,
        from: Option<u64>,
        to: Option<u64>,
    ) -> Option<TurnInfo> {
        match &self.transcript {
            Transcript::None => None,
            Transcript::ClaudeJsonl => crate::turn::read(path, repo, from, to),
            Transcript::Jsonl(spec) => crate::turn::read_jsonl(
                spec,
                &self.edit_tools,
                &self.shell_tools,
                path,
                repo,
                from,
                to,
            ),
        }
    }
}

/// `template` with each `{name}` of `vars` replaced, in one pass, so a value that
/// happens to contain `{name}` stays as it is.
fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after
            .find('}')
            .and_then(|close| Some((close, vars.iter().find(|(k, _)| *k == &after[..close])?)))
        {
            Some((close, (_, value))) => {
                out.push_str(value);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn binary_name(bin: &str, windows: bool) -> Option<&str> {
    if !windows {
        return Path::new(bin).file_name()?.to_str();
    }
    let tail = bin.rsplit(['/', '\\']).next()?;
    let tail = tail
        .strip_prefix(|c: char| c.is_ascii_alphabetic())
        .and_then(|rest| rest.strip_prefix(':'))
        .unwrap_or(tail);
    (!tail.is_empty()).then_some(tail)
}

/// The words of a shell command that only runs one program: quotes and backslashes
/// are undone (except unquoted `\` on Windows, which is a path separator), and
/// anything else the shell would act on (`;`, `&`, `|`, `<`, `>`, `$`, backticks,
/// parentheses, globs, a newline, a `~`, or cmd/PowerShell `%`, `^`, `@` on
/// Windows) gives `None`.
fn split_plain_for(command: &str, windows: bool) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '%' if windows => return None,
                        '\\' => match chars.next()? {
                            '"' => word.push('"'),
                            c @ ('\\' | '$' | '`') if !windows => word.push(c),
                            '\n' if !windows => {}
                            '\r' if !windows && chars.peek() == Some(&'\n') => {
                                chars.next();
                            }
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' if !windows => match chars.next()? {
                '\n' => {}
                '\r' if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                c => {
                    in_word = true;
                    word.push(c);
                }
            },
            '\\' => {
                in_word = true;
                word.push('\\');
            }
            ';' | '&' | '|' | '<' | '>' | '$' | '`' | '(' | ')' | '*' | '?' | '[' | '\n' | '#'
            | '{' | '}' => return None,
            '^' | '%' | '\r' if windows => return None,
            '@' if windows && !in_word => return None,
            '~' if !in_word => return None,
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// [`fill`] on every string in `v`.
fn fill_json(v: &serde_json::Value, vars: &[(&str, &str)]) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(fill(s, vars)),
        Value::Array(a) => Value::Array(a.iter().map(|x| fill_json(x, vars)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), fill_json(x, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The agent packs built into approbo.
pub fn builtin() -> &'static [Agent] {
    static AGENTS: LazyLock<Vec<Agent>> = LazyLock::new(|| {
        BUILTIN
            .iter()
            .map(|(name, text)| {
                parse(&format!("built-in agent {name}"), text).expect("valid agent pack")
            })
            .collect()
    });
    &AGENTS
}

/// Every agent pack in use: the plugins' agents, then the built-in ones a plugin
/// doesn't replace. Two plugin agents of one name: the first plugin's is used.
pub fn all() -> &'static [Agent] {
    static AGENTS: LazyLock<Vec<Agent>> = LazyLock::new(|| {
        // Unit tests don't read the config dir of whoever runs them.
        let user = if cfg!(test) {
            crate::plugins::Plugins::default()
        } else {
            crate::plugins::load(&crate::plugins::dir())
        };
        merge(user.plugins.into_iter().flat_map(|p| p.agents).collect())
    });
    &AGENTS
}

/// `user` agents, then the built-in ones none of them is named after.
fn merge(user: Vec<Agent>) -> Vec<Agent> {
    let mut agents: Vec<Agent> = Vec::new();
    for a in user {
        if !agents.iter().any(|q| q.name == a.name) {
            agents.push(a);
        }
    }
    let builtin = BUILTIN
        .iter()
        .filter(|(name, _)| !agents.iter().any(|q| q.name == *name))
        .map(|(name, text)| {
            parse(&format!("built-in agent {name}"), text).expect("valid agent pack")
        })
        .collect::<Vec<_>>();
    agents.extend(builtin);
    agents
}

/// The agent named `name`.
pub fn get(name: &str) -> Option<&'static Agent> {
    all().iter().find(|a| a.name == name)
}

/// The names of every known agent, for error messages.
pub fn names() -> Vec<&'static str> {
    all().iter().map(|a| a.name.as_str()).collect()
}

/// The agent approbo talks to when nothing names one.
pub fn default() -> &'static Agent {
    get(DEFAULT).expect("the default agent is built in")
}

/// The agent a session was recorded with; sessions from before agents were
/// recorded, or from an agent this build doesn't know, get the default.
pub fn for_session(name: Option<&str>) -> &'static Agent {
    name.and_then(get).unwrap_or_else(default)
}

fn non_empty_env(env: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn session_from(agents: &[Agent], env: impl Fn(&str) -> Option<String>) -> String {
    if let Some(id) = non_empty_env(&env, "APPROBO_SESSION") {
        return id;
    }
    agents
        .iter()
        .filter_map(|a| a.author.as_ref())
        .filter(|a| non_empty_env(&env, &a.env).is_some())
        .find_map(|a| non_empty_env(&env, a.session.as_deref()?))
        .unwrap_or_default()
}

fn author_from(agents: &[Agent], env: impl Fn(&str) -> Option<String>) -> Option<&str> {
    let authors: Vec<&Author> = agents
        .iter()
        .filter_map(|a| a.author.as_ref())
        .filter(|a| non_empty_env(&env, &a.env).is_some())
        .collect();
    authors
        .iter()
        .find(|a| {
            a.session
                .as_deref()
                .is_some_and(|s| non_empty_env(&env, s).is_some())
        })
        .or_else(|| authors.first())
        .map(|a| a.name.as_str())
}

/// The agent session a command runs in: `APPROBO_SESSION`, or the session
/// variable of the agent whose `author` variable is set. Empty outside any.
pub fn session_here() -> String {
    session_from(all(), |k| std::env::var(k).ok())
}

/// The author of notes written from inside an agent, by its environment.
pub fn author_here() -> Option<&'static str> {
    author_from(all(), |k| std::env::var(k).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude() -> &'static Agent {
        get("claude").unwrap()
    }

    #[test]
    fn builtin_packs_parse() {
        assert!(!builtin().is_empty());
        assert_eq!(default().name, "claude");
        assert_eq!(for_session(None).name, "claude");
        assert_eq!(for_session(Some("gone")).name, "claude");
    }

    #[test]
    fn reads_claude_code_hook_input() {
        let a = claude();
        let h = a
            .read(&json!({
                "hook_event_name": "PreToolUse",
                "session_id": "s1",
                "cwd": "/repo",
                "transcript_path": "/t.jsonl",
                "tool_name": "NotebookEdit",
                "tool_input": { "notebook_path": "/repo/a.ipynb" }
            }))
            .unwrap();
        assert_eq!(h.event, Event::PreTool);
        assert_eq!(h.session, "s1");
        assert_eq!(h.cwd, PathBuf::from("/repo"));
        assert_eq!(h.transcript.as_deref(), Some("/t.jsonl"));
        assert_eq!(h.tool, Tool::Edit(Some("/repo/a.ipynb".into())));

        let h = a
            .read(&json!({
                "hook_event_name": "PostToolUse", "session_id": "s1",
                "tool_name": "Bash", "tool_input": {}
            }))
            .unwrap();
        assert_eq!(h.tool, Tool::Shell(String::new()));

        let h = a
            .read(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": "s1", "prompt": "hi" }))
            .unwrap();
        assert_eq!((h.event, h.prompt.as_str()), (Event::Prompt, "hi"));
        assert_eq!(h.tool, Tool::Other);
    }

    #[test]
    fn unknown_or_missing_events_review_like_claude_code_always_did() {
        let a = claude();
        let h = a
            .read(&json!({ "session_id": "s", "last_assistant_message": "done" }))
            .unwrap();
        assert_eq!(h.event, Event::Stop);
        assert_eq!(h.last_message.as_deref(), Some("done"));
        let h = a
            .read(&json!({ "hook_event_name": "Notification", "session_id": "s", "last_assistant_message": " " }))
            .unwrap();
        assert_eq!(h.event, Event::Stop);
        assert_eq!(h.last_message, None);
        // No session: nothing to do.
        assert_eq!(a.read(&json!({ "hook_event_name": "Stop" })), None);
    }

    #[test]
    fn replies_and_resumes_like_claude_code_expects() {
        let a = claude();
        assert_eq!(
            a.block_reply("fix \"it\"\n{session}"),
            r#"{"decision":"block","reason":"fix \"it\"\n{session}"}"#
        );
        assert_eq!(a.context_reply("queued {x}"), "queued {x}");
        assert_eq!(
            a.resume_command("abc", "msg {session}").unwrap(),
            ["claude", "--resume", "abc", "msg {session}"]
        );
    }

    #[test]
    fn splits_only_plain_commands() {
        // POSIX shell rules; the Windows ones are tested in
        // `relayed_preserves_windows_backslashes_and_rejects_cmd_metachars`.
        let split_plain = |command: &str| split_plain_for(command, false);
        assert_eq!(
            split_plain(r#"approbo note 'a b' "c \"d\" \$e" f\ g """#).unwrap(),
            ["approbo", "note", "a b", r#"c "d" $e"#, "f g", ""]
        );
        for bad in [
            "a; b", "a && b", "a | b", "a > f", "a $(b)", "a `b`", "a \"$X\"", "a *", "a ~/x",
            "a\nb", "'open", "\"open", "a # c", "(a)",
        ] {
            assert_eq!(split_plain(bad), None, "{bad}");
        }
        // A `~` inside a word isn't expanded.
        assert_eq!(split_plain("a b~c").unwrap(), ["a", "b~c"]);
        // Unquoted and double-quoted backslash-newline continuations are elided.
        assert_eq!(
            split_plain("approbo note src/a.rs:1 \\\n \"reason\"").unwrap(),
            ["approbo", "note", "src/a.rs:1", "reason"]
        );
        assert_eq!(
            split_plain("approbo \\\r\n note no\\\nte \"hi\\\r\nthere\"").unwrap(),
            ["approbo", "note", "note", "hithere"]
        );
        // Trailing unquoted backslash with nothing after it is rejected.
        assert_eq!(split_plain("approbo note \\"), None);
    }

    #[test]
    fn author_and_session_ignore_empty_and_match_inherited_env() {
        let agents = builtin();
        let lookup = |pairs: &[(&str, &str)]| {
            let map: HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            move |k: &str| map.get(k).cloned()
        };

        // Empty or whitespace-only env vars are treated as unset.
        assert_eq!(
            author_from(
                agents,
                lookup(&[("CLAUDECODE", ""), ("CODEX_THREAD_ID", " ")])
            ),
            None
        );
        assert_eq!(
            session_from(
                agents,
                lookup(&[("CLAUDECODE", ""), ("CLAUDE_CODE_SESSION_ID", "s1")])
            ),
            ""
        );

        // Inherited outer author env without session does not shadow an inner agent with a session.
        let nested = lookup(&[("CLAUDECODE", "1"), ("CODEX_THREAD_ID", "t-123")]);
        assert_eq!(session_from(agents, &nested), "t-123");
        assert_eq!(author_from(agents, &nested), Some("Codex"));

        // Without any session var, falls back to the first active author.
        assert_eq!(
            author_from(agents, lookup(&[("CLAUDECODE", "1")])),
            Some("Claude")
        );
    }

    #[test]
    fn empty_json_strings_fall_back_to_next_pointer_or_default() {
        let ag = get("antigravity").unwrap();
        let h = ag
            .read(&json!({
                "hookEventName": "PreToolUse",
                "conversationId": "c1",
                "cwd": "",
                "workspacePaths": ["/ws"],
                "transcriptPath": "  ",
                "toolCall": {
                    "name": "edit_file",
                    "args": { "Path": "", "TargetFile": "/ws/a.rs" }
                }
            }))
            .unwrap();
        assert_eq!(h.cwd, PathBuf::from("/ws"));
        assert_eq!(h.transcript, None);
        assert_eq!(h.tool, Tool::Edit(Some("/ws/a.rs".into())));

        // Empty session string is ignored just like a missing session.
        assert_eq!(
            ag.read(&json!({ "hookEventName": "Stop", "conversationId": "" })),
            None
        );
        assert_eq!(
            ag.read(&json!({ "hookEventName": "Stop", "conversationId": "   " })),
            None
        );

        // When all cwd pointers are empty, cwd falls back to current_dir instead of "".
        let h = ag
            .read(&json!({
                "hookEventName": "Stop",
                "conversationId": "c1",
                "cwd": "",
                "workspacePaths": [""]
            }))
            .unwrap();
        assert_ne!(h.cwd, PathBuf::from(""));
    }

    #[test]
    fn fills_only_known_names_in_one_pass() {
        let vars = [("a", "{b}"), ("b", "B")];
        assert_eq!(fill("x{a}y{b}{c}{", &vars), "x{b}yB{c}{");
    }

    #[test]
    fn reads_antigravity_hook_input_and_replies() {
        let a = get("antigravity").unwrap();
        let h = a
            .read(&json!({
                "hookEventName": "PreToolUse",
                "conversationId": "c1",
                "workspacePaths": ["/ws"],
                "transcriptPath": "/t.jsonl",
                "toolCall": { "name": "edit_file", "args": { "Path": "/ws/a.rs" } }
            }))
            .unwrap();
        assert_eq!(h.event, Event::PreTool);
        assert_eq!(h.session, "c1");
        assert_eq!(h.cwd, PathBuf::from("/ws"));
        assert_eq!(h.tool, Tool::Edit(Some("/ws/a.rs".into())));

        let h = a
            .read(&json!({
                "hookEventName": "PreToolUse",
                "conversationId": "c1",
                "cwd": "/ws",
                "toolCall": { "name": "run_command", "args": { "CommandLine": "cargo test" } }
            }))
            .unwrap();
        assert_eq!(h.tool, Tool::Shell("cargo test".into()));

        assert_eq!(
            a.allow_reply(Event::PreTool).as_deref(),
            Some(r#"{"decision":"allow"}"#)
        );
        assert_eq!(a.allow_reply(Event::PostTool).as_deref(), Some("{}"));
        assert_eq!(a.allow_reply(Event::Stop).as_deref(), Some("{}"));
        assert_eq!(
            a.block_reply("fix it"),
            r#"{"decision":"continue","reason":"fix it"}"#
        );
        assert_eq!(
            a.context_reply("feedback"),
            r#"{"injectSteps":[{"systemMessage":{"systemMessage":"feedback"}}]}"#
        );
        assert_eq!(a.resume_command("c1", "msg"), None);
    }

    /// The parts of a `tests/agents/` file this check reads.
    #[derive(Deserialize)]
    struct CaseFile {
        agent: String,
        #[serde(default)]
        input: Vec<InputCase>,
        #[serde(default)]
        reply: Vec<ReplyCase>,
        #[serde(default)]
        resume: Vec<toml::Value>,
        #[serde(default)]
        relay: Vec<RelayCase>,
    }

    #[derive(Deserialize)]
    struct RelayCase {
        want: Vec<String>,
    }

    #[derive(Deserialize)]
    struct InputCase {
        json: String,
        #[serde(default)]
        want: HashMap<String, String>,
    }

    #[derive(Deserialize)]
    struct ReplyCase {
        kind: String,
        #[serde(default)]
        event: String,
    }

    /// Every built-in agent pack has its cases in `tests/agents/`, and they cover
    /// each event, tool and reply the pack has.
    #[test]
    fn agent_case_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agents");
        let mut problems = Vec::new();
        for a in builtin() {
            let shown = format!("{}.toml", a.name);
            let Ok(text) = std::fs::read_to_string(dir.join(&shown)) else {
                problems.push(format!("agent `{}` has no tests/agents/{shown}", a.name));
                continue;
            };
            let set: CaseFile = toml::from_str(&text).unwrap_or_else(|e| panic!("{shown}: {e}"));
            if set.agent != a.name {
                problems.push(format!("{shown} holds the cases of agent `{}`", set.agent));
            }
            let event_name = |e: Event| {
                serde_json::to_value(e)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            let mut events: Vec<Event> = a.events.values().copied().collect();
            events.dedup();
            for e in events {
                let e = event_name(e);
                if !set.input.iter().any(|c| c.want.get("event") == Some(&e)) {
                    problems.push(format!("{shown} has no [[input]] with event = \"{e}\""));
                }
            }
            let tools: Vec<String> = set
                .input
                .iter()
                .filter_map(|c| {
                    let v: serde_json::Value =
                        serde_json::from_str(&c.json).unwrap_or_else(|e| panic!("{shown}: {e}"));
                    a.input.tool.str(&v).map(String::from)
                })
                .collect();
            for t in a.edit_tools.iter().chain(&a.shell_tools) {
                if !tools.contains(t) {
                    problems.push(format!("{shown} has no [[input]] for tool `{t}`"));
                }
            }
            for kind in ["block", "context"] {
                if !set.reply.iter().any(|r| r.kind == kind) {
                    problems.push(format!("{shown} has no [[reply]] with kind = \"{kind}\""));
                }
            }
            for e in [
                Event::Prompt,
                Event::PreTool,
                Event::PostTool,
                Event::Stop,
                Event::End,
            ] {
                let name = event_name(e);
                if a.allow_reply(e).is_some()
                    && !set
                        .reply
                        .iter()
                        .any(|r| r.kind == "allow" && r.event == name)
                {
                    problems.push(format!(
                        "{shown} has no [[reply]] for kind = \"allow\", event = \"{name}\""
                    ));
                }
            }
            if set.resume.is_empty() {
                problems.push(format!("{shown} has no [[resume]]"));
            }
            if !a.relay.is_empty() {
                if !set.reply.iter().any(|r| r.kind == "relay") {
                    problems.push(format!("{shown} has no [[reply]] with kind = \"relay\""));
                }
                for kind in &a.relay {
                    let first = match kind {
                        Relayed::Note => "note",
                        Relayed::Commit => "hook",
                        Relayed::Resolve => "resolve",
                        Relayed::Status => "status",
                    };
                    if !set
                        .relay
                        .iter()
                        .any(|c| c.want.first().is_some_and(|w| w == first))
                    {
                        problems.push(format!("{shown} has no [[relay]] for {kind:?}"));
                    }
                }
                if !set.relay.iter().any(|c| c.want.is_empty()) {
                    problems.push(format!("{shown} has no [[relay]] the agent runs itself"));
                }
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }

    #[test]
    fn plugin_agents_come_first_and_replace_built_in_ones() {
        let mine = parse(
            "t",
            &include_str!("claude.toml").replace("Claude Code", "Mine"),
        )
        .unwrap();
        let extra = parse(
            "t",
            &include_str!("claude.toml").replace("name = \"claude\"", "name = \"extra\""),
        )
        .unwrap();
        let all = merge(vec![mine, extra]);
        let names: Vec<_> = all
            .iter()
            .map(|a| (a.name.as_str(), a.display.as_str()))
            .collect();
        // The plugins' first, then the built-in ones they don't replace.
        assert_eq!(
            names[..3],
            [
                ("claude", "Mine"),
                ("extra", "Claude Code"),
                ("antigravity", "Antigravity")
            ]
        );
        assert_eq!(names.len(), BUILTIN.len() + 1);
    }

    #[test]
    fn rejects_bad_packs() {
        let ok = include_str!("claude.toml");
        assert!(parse("t", ok).is_ok());
        let e = parse("t", &ok.replace("version = 1", "version = 9")).unwrap_err();
        assert!(e.contains("version 9"), "{e}");
        let e = parse(
            "t",
            &ok.replace("session = \"/session_id\"", "session = \"session_id\""),
        )
        .unwrap_err();
        assert!(e.contains("JSON pointer"), "{e}");
        let e = parse(
            "t",
            &ok.replace("PreToolUse = \"pre_tool\"", "PreToolUse = \"nope\""),
        )
        .unwrap_err();
        assert!(e.contains("nope"), "{e}");

        let base = ok.replace("transcript = \"claude-jsonl\"", "");
        let e = parse("t", &format!("{base}\n[transcript]\nprompt = \"/p\"\n")).unwrap_err();
        assert!(e.contains("transcript.kind"), "{e}");
        let e = parse("t", &format!("{base}\n[transcript]\nkind = \"type\"\n")).unwrap_err();
        assert!(e.contains("JSON pointer"), "{e}");
        let e = parse(
            "t",
            &format!(
                "{base}\n[transcript]\nkind = \"/type\"\nresult_exit_code = \"code \\\\d+\"\n"
            ),
        )
        .unwrap_err();
        assert!(e.contains("capture group"), "{e}");
    }

    #[test]
    fn antigravity_reads_declarative_jsonl_transcript() {
        let a = get("antigravity").unwrap();
        let dir = crate::testutil::temp_dir("ag-transcript");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let edited = repo.join("src").join("lib.rs");
        let edited_json = edited.display().to_string().replace('\\', "\\\\");
        let f = repo.join("transcript_full.jsonl");
        let lines = [
            r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nFix the limiter\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"}"#.to_owned(),
            format!(
                r#"{{"step_index":1,"type":"PLANNER_RESPONSE","content":"Editing now.","tool_calls":[{{"name":"edit_file","args":{{"Path":"{edited_json}"}}}},{{"name":"run_command","args":{{"CommandLine":"cargo test"}}}},{{"name":"invoke_subagent","args":{{"Role":"Test Helper"}}}}]}}"#
            ),
            r#"{"step_index":2,"type":"GENERIC","content":"Made 1 replacement."}"#.to_owned(),
            r#"{"step_index":3,"type":"GENERIC","content":"Created At: t\nCommand exited with code 0.\n\nCommand output:\ntest result: ok. 5 passed; 0 failed"}"#.to_owned(),
            r#"{"step_index":4,"type":"GENERIC","content":"Launched subagent."}"#.to_owned(),
            r#"{"step_index":5,"type":"PLANNER_RESPONSE","content":"Fixed the limiter and tests pass."}"#.to_owned(),
        ];
        std::fs::write(&f, lines.join("\n") + "\n").unwrap();

        assert_eq!(a.first_prompt(&f).as_deref(), Some("Fix the limiter"));
        assert_eq!(
            a.last_reply(&f, None).as_deref(),
            Some("Fixed the limiter and tests pass.")
        );
        let t = a.turn(&f, &repo, None, None).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("Fix the limiter"));
        assert_eq!(t.edits.len(), 1);
        assert_eq!(t.edits[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(t.commands.len(), 1);
        assert_eq!(t.commands[0].command, "cargo test");
        assert_eq!(t.commands[0].kind, crate::turn::CmdKind::Test);
        assert_eq!(t.commands[0].ok, Some(true));
        assert_eq!(t.subagents, ["Test Helper"]);
        assert!(matches!(
            t.verify(),
            crate::turn::Verify::Passed { tests: true, .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_jsonl_transcript_supports_id_matching_and_error_flag() {
        let toml = format!(
            "{}\n[transcript]\nkind = \"/kind\"\nprompt_kind = \"user\"\nprompt = \"/text\"\nassistant_kind = \"model\"\nreply = \"/text\"\ntool_calls = \"/calls\"\ntool_name = \"/tool\"\ntool_id = \"/id\"\ntool_file = \"/args/path\"\ntool_command = \"/args/cmd\"\nresult_kind = \"result\"\nresult_id = \"/call_id\"\nresult_output = \"/out\"\nresult_error = \"/failed\"\n",
            include_str!("claude.toml").replace("transcript = \"claude-jsonl\"", "")
        );
        let a = parse("custom", &toml).unwrap();
        let dir = crate::testutil::temp_dir("custom-transcript");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let f = repo.join("t.jsonl");
        let lines = [
            r#"{"kind":"user","text":"Run tests"}"#,
            r#"{"kind":"model","calls":[{"id":"c1","tool":"Bash","args":{"cmd":"cargo test"}}]}"#,
            r#"{"kind":"result","call_id":"c1","out":"boom","failed":true}"#,
            r#"{"kind":"model","text":"Tests failed."}"#,
        ];
        std::fs::write(&f, lines.join("\n") + "\n").unwrap();

        let t = a.turn(&f, &repo, None, None).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("Run tests"));
        assert_eq!(t.commands.len(), 1);
        assert_eq!(t.commands[0].ok, Some(false));
        assert_eq!(t.commands[0].output, "boom");
        assert_eq!(a.last_reply(&f, None).as_deref(), Some("Tests failed."));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_empty_or_whitespace_agent_names() {
        let ok = include_str!("claude.toml");
        for bad in ["", "   ", "my agent", "my\tagent"] {
            let text = ok.replace("name = \"claude\"", &format!("name = {bad:?}"));
            let err = parse("t", &text).unwrap_err();
            assert!(err.contains("name"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn relayed_preserves_windows_backslashes_and_rejects_cmd_metachars() {
        assert_eq!(
            split_plain_for(
                r#"C:\Users\me\.cargo\bin\approbo.exe note src\a.rs:1 "reason""#,
                true
            )
            .unwrap(),
            [
                r"C:\Users\me\.cargo\bin\approbo.exe",
                "note",
                r"src\a.rs:1",
                "reason"
            ]
        );
        let codex = get("codex").unwrap();
        assert_eq!(
            codex
                .relayed_for(
                    r#"C:\Users\me\.cargo\bin\approbo.exe note src\a.rs:1 reason"#,
                    true
                )
                .unwrap(),
            ["note", r"src\a.rs:1", "reason"]
        );
        for bad in [
            "approbo note a.rs:1 ^& calc",
            "approbo note a.rs:1 %TEMP%",
            "approbo note a.rs:1 \"%TEMP%\"",
            "approbo note @args",
            "approbo note a.rs:1 foo\rbar",
        ] {
            assert_eq!(codex.relayed_for(bad, true), None, "{bad}");
        }
    }

    #[test]
    fn pointers_from_rejects_empty_and_preserves_transcript_prefix() {
        let ok = include_str!("claude.toml");
        let empty_sess = ok.replace("session = \"/session_id\"", "session = \"\"");
        let err = parse("t", &empty_sess).unwrap_err();
        assert!(err.contains("input.session"), "{err}");

        let base = ok.replace("transcript = \"claude-jsonl\"", "");
        let bad_kind = format!("{base}\n[transcript]\nkind = \"type\"\n");
        let err = parse("t", &bad_kind).unwrap_err();
        assert!(err.contains("transcript.kind"), "{err}");
        assert!(!err.contains("input.transcript.kind"), "{err}");

        let empty_prompt = format!("{base}\n[transcript]\nkind = \"/type\"\nprompt = \"\"\n");
        let err = parse("t", &empty_prompt).unwrap_err();
        assert!(err.contains("transcript.prompt"), "{err}");
        assert!(!err.contains("input.transcript.prompt"), "{err}");
    }
}
