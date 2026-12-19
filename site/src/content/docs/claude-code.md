---
title: "Set up Claude Code"
slug: docs/claude-code
---

approbo connects to Claude Code through hooks and a skill. The hooks track what
each session edits, open a review when the agent finishes a turn, and send your
feedback back. The skill teaches the agent how to explain its changes with
`approbo note` and how to act on your review.

## Install the hooks and the skill

1. Run the setup wizard:

   ```sh
   approbo setup
   ```

   It asks a few questions about how you like to review (Enter keeps each
   default), then asks where to install the hooks. Pick `user` to enable approbo
   for every project, or `project` for the current repository only.

   Your existing Claude Code settings stay untouched, and approbo saves a backup
   at `settings.json.bak-approbo`.

2. Start Claude Code in a git repository and ask it to make a change. approbo
   begins tracking when you send a prompt, so a turn that was already running
   before you ran `setup` won't open a review.

3. When the agent finishes its turn, approbo opens with the files it changed.
   Press `t` (or click **Turn** in the top bar) to see your prompt and the
   checks the agent ran.

4. Review and submit. If you only approved changes (or left them undecided) and
   wrote no notes, the agent finishes its turn. Otherwise, your review goes
   straight back as its next instruction, and the next review shows what it
   changed in response.

To skip the preference questions and only install or refresh the hooks and
skill, run `approbo setup --hooks`. Run `approbo setup --dry-run` to preview
what it would write without changing anything. See
[`approbo setup`](cli.md#approbo-setup) for all options, including `--project`
and `--remove`.

After `approbo update`, if a new release changes the hook setup, approbo offers
to update your settings the next time you open a review.

## What the hooks do

`approbo setup` registers five hooks in `settings.json`:

| Event | What approbo does |
|---|---|
| `UserPromptSubmit` | Starts a turn for the session and delivers any queued feedback with your prompt. |
| `PreToolUse` | Saves each file's contents before an edit tool writes it, or snapshots repositories before a `Bash` command. |
| `PostToolUse` | Checks what changed after a `Bash` command so shell edits (`cargo fmt`, codegen, `rm`) are captured too. |
| `Stop` | Opens the review for the files changed during the turn and returns your feedback to the agent. |
| `SessionEnd` | Marks the session as ended so a later `approbo session` review can resume it with `claude --resume`. |

The `Stop` hook gets a 24-hour timeout so Claude Code won't cut a long review
short. If you prefer to add the hooks by hand, run `approbo setup --hooks
--dry-run` to print the exact JSON.

## Committing from a review

When you ask for a commit during a review (`o`, see
[Asking for a commit](reviewing.md#asking-for-a-commit)), the agent commits with
`approbo hook --commit` instead of `git commit`. In Claude Code's auto mode,
hook feedback is treated as tool output rather than a direct user request, so a
plain `git commit` gets blocked.

`approbo hook --commit` verifies that a review actually asked for a commit,
commits only the files that session changed, and runs at most once per request.
`approbo setup` adds `Bash(approbo hook --commit *)` to `permissions.allow` in
`settings.json` so it runs without prompting you, and `approbo setup --remove`
removes it along with the hooks.

## The skill

`approbo setup` installs a skill at `~/.claude/skills/approbo/SKILL.md` (run
`approbo skill path` to see the exact location, or `approbo skill` to print it).
It teaches the agent to:

- explain non-obvious changes with `approbo note` (see
  [Agent notes](agent-notes.md));
- answer your review questions on the lines you asked about, so the answer shows
  right under your question in the next review;
- apply every requested change itself, since approbo never edits files on disk.

Pass `--no-skill` to `approbo setup` if you only want the hooks.

## Turn approbo off

To turn approbo off for one Claude Code session, set `APPROBO_DISABLE` to any
value:

```sh
APPROBO_DISABLE=1 claude
```

To remove the hooks permanently, run `approbo setup --remove`. Delete the folder
shown by `approbo skill path` if you want to remove the skill too.

## Use the terminal interface from the hook

When there's a display, the hook opens the desktop window. If you prefer the
terminal interface (`mode = "tui"` in [`config.toml`](configuration.md#ui),
`APPROBO_UI=tui`, or on a headless machine), approbo can't draw inside Claude
Code's own terminal because Claude Code is using it. Instead, it opens the
review in one of two ways:

- Inside tmux, it opens a popup over Claude Code's pane (requires tmux 3.2 or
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
