---
title: "approbo with other tools"
slug: docs/other-tools
---

## Other coding agents

`approbo setup` connects [Claude Code](claude-code.md), Google Antigravity, and
OpenAI Codex through their hooks, and you can connect other hook-capable agents
with an [agent pack](agent-packs.md) in a [plugin](plugins.md).

With any other agent (such as Cursor or Aider), run `approbo` in your
repository once the agent finishes. Your review prints as Markdown and is saved
to `.git/approbo-feedback.md`, ready to paste back into the agent's chat. If
the agent can run shell commands, it can also leave [notes](agent-notes.md)
with `approbo note`.

## Hunk

approbo reads the agent-context JSON and live-comment batch files written for
the Hunk review tool without modification. Pass them with
`approbo --agent-context FILE` or pipe them to `approbo note --stdin`. See
[Notes file format](notes-format.md).

## Diff pagers

approbo can act as git's pager so `git diff` and `git show` open directly in a
review, or you can bind it to git aliases while keeping your regular pager. See
[git's pager](pager.md#gits-pager).

## Your editor

Approving a hunk in approbo never stages it, and staging a hunk in your editor
never approves it in approbo. Your editor's source control panel always shows
the real git state, while approbo keeps its own record of what you've reviewed.
See [Reviews and approvals](how-it-works.md).

## GitHub

`approbo pr` fetches and reviews a GitHub pull request locally, and `--post`
publishes your review comments back to GitHub. See
[Pull requests](pull-requests.md).
