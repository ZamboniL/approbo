---
title: "Files approbo keeps"
slug: docs/files
---

approbo stores repository-specific state inside the repository's `.git` folder
(or the worktree's git directory for linked worktrees), so it's never committed
and never shows up in a diff. All files are written atomically.

## In the repository

| Path | What it holds | Lifetime |
|---|---|---|
| `.git/approbo-feedback.md` | feedback from your latest manual or `approbo session` review | overwritten on the next review |
| `.git/approbo-review-N.json` | fallback payload when `approbo pr N --post` fails | kept until you delete it |
| `.git/approbo/approved.json` | hunks approved in plain `approbo` reviews | cleared by `approbo reset` or when `HEAD` changes for that file |
| `.git/approbo/notes.json` | pending [agent notes](agent-notes.md) | cleared per file on submit |
| `.git/approbo/draft.json` | [unsubmitted review drafts](how-it-works.md#unsubmitted-reviews) | cleared on submit or skip; expires after 14 days |

You can safely delete `.git/approbo/` whenever no review is open. Doing so
clears saved approvals, drafts, and pending agent notes for that repository.

## In your config directory and home folder

| Path | What it holds |
|---|---|
| [config directory](configuration.md) | `config.toml`, `trusted.json` (trusted repo checks), `window.json` (remembered window layout), custom grammars, themes, extensions, and [plugins](plugins.md) |
| `<config_dir>/sessions/<id>/` | per-session hook state (`state.json`, pre-edit snapshots in `blobs/`, queued `pending.md`, and long `feedback.md`); pruned after 14 days |
| `~/.claude/settings.json`, `~/.codex/hooks.json`, `~/.gemini/config/hooks.json` | hooks added by `approbo setup` for Claude Code, Codex and Antigravity, plus Claude Code's permission rules when you allow approbo's commands (backup saved next to each, such as `settings.json.bak-approbo`) |
| `~/.claude/skills/approbo/SKILL.md`, `~/.agents/skills/approbo/SKILL.md`, `~/.gemini/config/skills/approbo/SKILL.md` | the agent skill installed by `approbo setup` |
| system temp directory | short-lived files for external editor hand-off and tmux/terminal hook reviews |

With `approbo setup --project`, the hooks and skill go into the repository instead
(`.claude/`, `.codex/` or `.agents/`), as listed in
[Where setup writes](agents.md#where-setup-writes). Plugin agents use the folders
their [agent pack](agent-packs.md) names.
