---
title: "Agent packs"
slug: docs/agent-packs
---

An agent pack tells approbo how to integrate with a coding agent. Because each
agent formats its hook input, event names, tool names, and expected responses
differently, a pack maps those onto approbo's five session lifecycle events:
starting a turn, snapshotting files before edits, checking changes after shell
commands, opening the review when the agent stops, and ending the session.
Everything else (the review UI, risk flags, and feedback format) stays the same
across every agent.

Each pack is a single TOML file. approbo includes built-in packs, and you can
add new ones or replace built-in ones through [plugins](plugins.md).

## The built-in packs

| Pack | Agent |
|---|---|
| `claude` | Claude Code (default when `--agent` isn't specified) |
| `antigravity` | Google Antigravity |
| `codex` | OpenAI Codex CLI |

Connect an agent through its pack with `approbo setup --hooks --agent NAME`.
The installed hooks run `approbo hook --agent NAME`. See
[`approbo setup`](cli.md#approbo-setup).

### Codex

`approbo setup --hooks --agent codex` installs the hooks in
`~/.codex/hooks.json` and the skill in `~/.agents/skills/approbo/SKILL.md` (or
`.codex/hooks.json` and `.agents/skills/` with `--project`). After setup, open
Codex, run `/hooks`, and trust approbo's hooks so Codex allows them to run. If
you use a custom `CODEX_HOME`, copy `hooks.json` there yourself.

Because Codex edits files with `apply_patch` (which can touch several files at
once), approbo snapshots your repositories around each patch the same way as a shell
command. Codex doesn't have a stable transcript format yet, so Codex reviews
don't include a [Turn overview](turn.md).

Codex's `workspace-write` sandbox mounts `.git` read-only, which prevents
`approbo note` and `approbo hook --commit` from writing there directly, and
keeps `approbo resolve` and `approbo status` from writing approbo's session
state. Because Codex runs
hooks outside the sandbox, the pack [relays](#relay) those commands:
the `PreToolUse` hook runs the command on Codex's behalf and returns its output
in the hook reply (Codex displays this as a command blocked by the hook with
approbo's output attached).

## Add an agent pack

To add a custom agent pack (for example, `mine`), place it in a plugin's
`agents/` folder:

1. Create the plugin folder:

   ```sh
   mkdir -p ~/.config/approbo/plugins/mine/agents
   ```

2. Write `~/.config/approbo/plugins/mine/plugin.toml`:

   ```toml
   version = 1
   name = "mine"
   description = "My agent"
   ```

3. Write `~/.config/approbo/plugins/mine/agents/mine.toml`. Starting from a copy
   of [`src/agents/claude.toml`](https://github.com/ZamboniL/approbo/tree/main/src/agents)
   is usually quickest; adjust `name`, `display`, and the hook mappings to
   match your agent (see [The pack format](#the-pack-format)).

4. Check that approbo loaded it:

   ```sh
   approbo plugins
   ```

5. Install its hooks:

   ```sh
   approbo setup --hooks --agent mine
   ```

A plugin pack with the same name as a built-in pack replaces it. Before
removing a custom plugin later, run `approbo setup --remove --agent mine`.

## Try a pack

`approbo agent` lets you test how a pack parses hook inputs, formats replies,
and relays commands without running a live hook (`--agent` selects the pack,
defaulting to `claude`):

```sh
# Parse a hook JSON payload from stdin
echo '{"hook_event_name":"PreToolUse","session_id":"s1","cwd":"/repo","tool_name":"Bash","tool_input":{"command":"cargo test"}}' | approbo agent read

# Inspect replies for block, context, allow, or relay events
approbo agent --agent antigravity reply block "Fix the test."
approbo agent --agent antigravity reply allow pre_tool
approbo agent --agent codex reply relay "approbo: note saved"

# Check whether a shell command would be relayed (prints JSON args or null)
approbo agent --agent codex relay 'approbo note a.rs:3 "Refill by time"'

# Print the session resume command as a JSON array
approbo agent resume abc "Fix the test."

# Inspect what the pack reads from a session transcript
approbo agent --agent antigravity transcript /path/to/transcript_full.jsonl --repo .
```

## The pack format

```toml
version = 1
name = "claude"
display = "Claude Code"
author = { env = "CLAUDECODE", name = "Claude", session = "CLAUDE_CODE_SESSION_ID" }
transcript = "claude-jsonl"

[input]
event = "/hook_event_name"
session = "/session_id"
cwd = "/cwd"
transcript = "/transcript_path"
prompt = "/prompt"
tool = "/tool_name"
file_path = ["/tool_input/file_path", "/tool_input/notebook_path"]
command = "/tool_input/command"
last_message = "/last_assistant_message"

[events]
UserPromptSubmit = "prompt"
PreToolUse = "pre_tool"
PostToolUse = "post_tool"
Stop = "stop"
SessionEnd = "end"
"*" = "stop"

[tools]
edit = ["Edit", "Write", "MultiEdit", "NotebookEdit"]
shell = ["Bash"]

[reply]
context = "{message}"
block = { decision = "block", reason = "{message}" }

[resume]
command = ["claude", "--resume", "{session}", "{message}"]

[install]
layout = "matcher_groups"
user_dir = "~/.claude"
project_dir = ".claude"
settings = "settings.json"
skill = "skills/approbo/SKILL.md"

[[install.hooks]]
event = "Stop"
timeout = 86400
```

Unknown keys or syntax errors cause the plugin to be skipped; run
`approbo plugins` to see any warnings.

### Top-level keys

`version`
: Format version. Required; must be `1`.

`name`
: Pack identifier used by `--agent` and saved with sessions. Required.

`display`
: Human-readable agent name shown in `approbo setup` and `approbo plugins`.
  Required.

`author`
: Optional `{ env = "...", name = "...", session = "..." }`. When `env` is set
  in the environment, `approbo note` defaults its author label to `name`, and
  files the note under the session id in the `session` variable (if given), so
  only that session's review shows it.

`transcript`
: How to parse session transcripts for the [Turn overview](turn.md). Accepts
  `"claude-jsonl"`, `"none"` (default), or a [`[transcript]`](#transcript)
  table describing a JSONL format.

### `[input]`

[JSON pointers](https://www.rfc-editor.org/rfc/rfc6901) locating fields in the
hook's JSON payload. Each key accepts a single pointer or a list (first string
match wins):

| Key | Meaning |
|---|---|
| `session` | session ID (required; inputs without one are ignored) |
| `event` | hook event name, mapped through `[events]` |
| `cwd` | session working directory (defaults to the hook's own directory) |
| `transcript` | path to the session transcript |
| `prompt` | user prompt on a `prompt` event |
| `tool` | tool name, mapped through `[tools]` |
| `file_path` | file path for an edit tool |
| `command` | shell command for a shell tool |
| `last_message` | agent's last reply |

### `[events]`

Maps the agent's event names to approbo's five events: `prompt`, `pre_tool`,
`post_tool`, `stop`, and `end`. `"*"` acts as a fallback for unmapped events.

### `[tools]`

Lists tool names under `edit` (writes a single file named by `file_path`) and
`shell` (runs a shell command). Other tools are ignored.

### `[reply]`

Templates for what approbo prints back to the agent. Strings print verbatim and
tables serialize as JSON; `{message}` is replaced with the feedback text.

- `block` (required): printed on `stop` when there is feedback.
- `context` (required): printed on `prompt` when queued feedback is delivered.
- `allow_prompt`, `allow_pre_tool`, `allow_post_tool`, `allow_stop`,
  `allow_end`: optional replies when no feedback is sent (leave unset if the
  agent expects empty output).

### `[resume]`

Optional `command` array used to resume an ended session (with `{session}` and
`{message}` placeholders). Without it, late feedback waits for your next
prompt.

### `[relay]`

For agents whose sandbox blocks writes to `.git` while their hooks run outside
the sandbox. When the agent tries to run a matching `approbo` command, the
`pre_tool` hook executes it in the session directory and returns `reply` so the
agent doesn't run it a second time.

Only standalone `approbo` commands with plain or quoted arguments are relayed
(commands with shell chaining, pipes, redirects, variable expansion, globs, or
`approbo note --stdin` run normally in the agent). Relayed notes are signed
with the pack's `author`.

- `commands` (required): list containing any of `note` (for `approbo note`),
  `commit` (for `approbo hook --commit`), `resolve` (for `approbo resolve`) and
  `status` (for `approbo status`).
- `reply` (required): reply template printed on `pre_tool` with `{message}`
  holding the command's exit status and output.

### `[transcript]`

Instead of a built-in preset name (`"claude-jsonl"` or `"none"`), any pack
(built-in or in a plugin) can declare a `[transcript]` table describing a
JSONL transcript with JSON pointers. Built-in Antigravity uses this table:

```toml
[transcript]
kind = "/type"
prompt_kind = "USER_INPUT"
prompt = "/content"
prompt_tag = "USER_REQUEST"
assistant_kind = "PLANNER_RESPONSE"
reply = "/content"
tool_calls = "/tool_calls"
tool_name = "/name"
tool_file = ["/args/Path", "/args/TargetFile", "/args/AbsolutePath"]
tool_command = "/args/CommandLine"
subagent_tools = ["invoke_subagent"]
subagent_name = ["/args/Role", "/args/TypeName"]
result_kind = "GENERIC"
result_output = "/content"
result_exit_code = 'Command exited with code (\d+)'
```

Each pointer key accepts a single JSON pointer or a list (first match wins),
and each `*_kind` key accepts a single string or a list:

| Key | Meaning |
|---|---|
| `kind` | JSON pointer to the entry type (required) |
| `prompt_kind`, `prompt` | entry kind(s) and pointer to the user's prompt text |
| `prompt_tag` | optional XML tag wrapping the prompt (for example, `USER_REQUEST`) |
| `assistant_kind`, `reply` | entry kind(s) and pointer to the agent's reply text |
| `tool_calls` | pointer to the array of tool call objects in an assistant entry |
| `tool_name`, `tool_id` | pointers inside a tool call to its name (matched against `[tools]`) and optional ID |
| `tool_file`, `tool_command` | pointers inside a tool call to the edited file path or shell command |
| `subagent_tools`, `subagent_name` | tool names that launch sub-agents and pointer to their label |
| `result_kind`, `result_id` | tool result entry kind(s) and optional pointer matching `tool_id` |
| `result_output` | pointer to the tool result text |
| `result_error`, `result_exit_code` | pointer to a boolean error flag, or a regex whose first capture group is the exit code |

When `result_id` is unset or absent on a result entry, approbo pairs tool
results with the turn's tool calls in order.

### `[install]`

Tells `approbo setup` where to write hooks, skills, and permissions:

- `layout` (required): `matcher_groups` (Claude Code and Codex) or `named_hook`
  (Antigravity).
- `user_dir`, `project_dir`, `settings` (required): user config folder,
  per-repo folder, and settings file name.
- `other_settings`: optional list of other settings files to check for
  duplicate hooks.
- `skill`: optional path for the [approbo skill](cli.md#approbo-skill).
- `permission`: optional allow rule for `approbo hook --commit` (`{bin}` is the
  approbo binary path).
- `command_permission`: optional allow rule for each of approbo's agent
  commands (`note`, `notes`, `feedback`, `resolve`, `status`), added only with
  `approbo setup --allow-commands`. `{bin}` is the binary and `{command}` the
  command, for example `"Bash({bin} {command} *)"`.
- `[[install.hooks]]`: hooks to register, each with `event`, optional
  `matcher`, and `timeout` in seconds.
