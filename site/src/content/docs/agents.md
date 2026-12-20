---
title: "Connect your agent"
slug: docs/agents
---

approbo connects to Claude Code, Codex and Google Antigravity through hooks and
a skill. The hooks track what each session edits, open a review when the agent
finishes a turn, and send your feedback back. The skill teaches the agent how to
explain its changes with `approbo note` and how to act on your review.

Each agent is described by an [agent pack](agent-packs.md), and plugins can add
packs for other agents. Using an agent approbo can't connect to? Run `approbo`
in the repository after it finishes, and your review prints as Markdown you can
paste back (see [Other tools](other-tools.md)).

## Install the hooks and the skill

1. Run the setup wizard:

   ```sh
   approbo setup
   ```

   It asks a few questions about how you like to review (Enter keeps each
   default), then which coding agents you use, then where to install their
   hooks. Pick `user` to enable approbo for every project, or `project` for the
   current repository only.

   approbo only adds its own hooks to each agent's settings, and saves a backup
   of the file it changes (for example `settings.json.bak-approbo`).

2. Start your agent in a git repository and ask it to make a change. approbo
   begins tracking when you send a prompt, so a turn that was already running
   before you ran `setup` won't open a review.

3. When the agent finishes its turn, approbo opens with the files it changed.
   Open the **Turn** tab to see your prompt and the
   checks the agent ran.

4. Review and submit. If you only approved changes (or left them undecided) and
   wrote no notes, the agent finishes its turn. Otherwise, your review goes
   straight back as its next instruction, and the next review shows what it
   changed in response.

To skip the preference questions and only install or refresh the hooks and
skill, run `approbo setup --hooks`. It sets up Claude Code unless you name
another agent with `--agent codex` or `--agent antigravity`. Run
`approbo setup --dry-run` to preview what it would write without changing
anything. See [`approbo setup`](cli.md#approbo-setup) for all options, including
`--project` and `--remove`.

After `approbo update`, if a new release changes the hook setup, approbo offers
to update your settings the next time you open a review.

## Where setup writes

| Agent | Hooks, for every project | Hooks, for one repository | Skill |
|---|---|---|---|
| Claude Code | `~/.claude/settings.json` | `.claude/settings.json` | `~/.claude/skills/approbo/SKILL.md` |
| Codex | `~/.codex/hooks.json` | `.codex/hooks.json` | `~/.agents/skills/approbo/SKILL.md` |
| Antigravity | `~/.gemini/config/hooks.json` | `.agents/hooks.json` | `~/.gemini/config/skills/approbo/SKILL.md` |

With `--project`, the skill goes in the repository too, next to the hooks
(`.claude/skills/`, `.agents/skills/`). Codex reads hooks from a repository's
`.codex/` only once you trust that project.

## What the hooks do

`approbo setup` registers a hook for each point in a turn that approbo cares
about. The event names differ between agents; the agent pack maps them:

| Event (Claude Code, Codex) | Antigravity | What approbo does |
|---|---|---|
| `UserPromptSubmit` | `PreInvocation` | Starts a turn for the session and delivers any queued feedback with your prompt. |
| `PreToolUse` | `PreToolUse` | Saves each file's contents before an edit tool writes it, or snapshots repositories before a shell command. |
| `PostToolUse` | `PostToolUse` | Checks what changed after a shell command so shell edits (`cargo fmt`, codegen, `rm`) are captured too. |
| `Stop` | `Stop` | Opens the review for the files changed during the turn and returns your feedback to the agent. |
| `SessionEnd` | none | Marks the session as ended so a later `approbo session` review can resume it (`claude --resume`, `codex resume`). |

The `Stop` hook gets a 24-hour timeout so the agent won't cut a long review
short. If you prefer to add the hooks by hand, run `approbo setup --hooks
--dry-run` (with `--agent` for Codex or Antigravity) to print the exact JSON.

Codex edits files with `apply_patch`, which can touch several files at once, so
approbo snapshots the session's repositories around it the way it does around a
shell command.

## Committing from a review

When you [ask for a commit](reviewing.md#asking-for-a-commit) during a review, the agent commits with
`approbo hook --commit` instead of `git commit`. `approbo hook --commit`
verifies that a review actually asked for a commit, commits only the files that
session changed, and runs at most once per request.

- **Claude Code:** in auto mode, hook feedback is treated as tool output rather
  than a direct user request, so a plain `git commit` gets blocked, and Claude
  Code asks you before it runs `approbo hook --commit`. To let the commit run
  without asking, allow approbo's commands (see
  [Commands the agent runs](#commands-the-agent-runs)).
- **Codex:** its sandbox makes `.git` read-only, so the agent couldn't run
  `approbo note` or `approbo hook --commit` itself, and `approbo resolve` and
  `approbo status` can't write approbo's session state. approbo's hooks run
  outside the sandbox, so approbo runs those commands for the agent and tells it
  what they printed.
- **Antigravity** has no permission list, so it may ask you before it runs the
  commit.

## Commands the agent runs

While it works, the agent runs approbo's own commands: `approbo note` to explain
a change, `approbo feedback` and `approbo status` to see your last review and
what's still waiting, and `approbo resolve` to reply to your items. Each only
reads or writes approbo's notes and review state, never your files or git.

Claude Code asks you before each of these, and before `approbo hook --commit`,
unless they're allowed. To allow them, answer yes when `approbo setup` asks, or
run:

```sh
approbo setup --hooks --allow-commands
```

That adds `Bash(approbo note *)`, `Bash(approbo notes *)`,
`Bash(approbo feedback *)`, `Bash(approbo resolve *)`, `Bash(approbo status *)`
and `Bash(approbo hook --commit *)` to `permissions.allow` (with the full path of the
binary when approbo isn't on your `PATH`). It's off unless you ask for it;
`approbo setup --remove` takes the rules out. Codex runs these commands through
approbo's hook, and Antigravity has no permission list, so neither needs it.

The commit rule allows no commit you didn't ask for: `approbo hook --commit`
commits only after a review asks for a commit, only the files that session
changed, and at most once per request.

## The skill

`approbo setup` installs a skill that teaches the agent to:

- explain non-obvious changes with `approbo note` (see
  [Agent notes](agent-notes.md));
- reply to each item of your review by its id with `approbo resolve` (fixed,
  answered, or declined with a reason), so the reply shows right under the item
  in the next review;
- check with `approbo status` what you've approved and what's still waiting, so
  it leaves approved code alone;
- apply every requested change itself, since approbo never edits files on disk.

Run `approbo skill path` to see where it is (add `--agent` for Codex or
Antigravity), or `approbo skill` to print it. Pass `--no-skill` to
`approbo setup` if you only want the hooks.

## Turn approbo off

To turn approbo off for one session, set `APPROBO_DISABLE` to any value when you
start the agent:

```sh
APPROBO_DISABLE=1 claude
APPROBO_DISABLE=1 codex
```

To remove the hooks permanently, run `approbo setup --remove` (with `--agent`
for Codex or Antigravity). Delete the folder shown by `approbo skill path` if you
want to remove the skill too.

## Use the terminal interface from the hook

When there's a display, the hook opens the desktop window. If you prefer the
terminal interface (`mode = "tui"` in [`config.toml`](configuration.md#ui),
`APPROBO_UI=tui`, or on a headless machine), approbo can't draw inside the
agent's own terminal because the agent is using it. Instead, it opens the review
in one of two ways:

- Inside tmux, it opens a popup over the agent's pane (requires tmux 3.2 or
  newer). Set `tmux = "split"` in `[ui]` for a side pane, or `tmux = "window"`
  for a new tmux window.
- Outside tmux, it launches the command in `terminal` with the review command
  appended:

  ```toml
  [ui]
  mode = "tui"
  terminal = ["wezterm", "start", "--"]
  ```

  `["kitty"]` and `["gnome-terminal", "--wait", "--"]` work the same way.

If neither tmux nor `terminal` is available, approbo falls back to the desktop
window when a display is present, or prints an error and lets the agent finish
its turn.
