---
title: "Limitations"
slug: docs/limitations
---

These are the known rough edges in approbo.

## Concurrent sessions running shell commands

When two agent sessions work in the same repository at the same time and one
runs shell commands, approbo can't always tell which session modified a file.
The review for that turn may include edits from the other session. Sessions
that only use file-editing tools don't have this issue.

## Risk flags are pattern-based

[Risk flags](risk-flags.md) rely on patterns rather than a full compiler or
type checker, so they can miss real issues or flag harmless code. The callers
check looks up function names in unmodified files and skips functions that
share a name with another definition.

## Partial rejections

Rejecting one hunk while approving related hunks can leave the code in a state
that doesn't compile. The agent gets your rejection and can fix it, but approbo
doesn't verify that the result builds.

## Commenting limits

Line comments, per-line decisions, and scoped suggested edits only attach to lines inside a diff hunk, not unchanged context lines shown by full-file view. Binary files can be approved or rejected as a whole, not decided or commented on line by line. Submodules aren't reviewed.

## Non-UTF-8 file names

On Linux, files whose names aren't valid UTF-8 are skipped with a warning and
left out of the review.

## Pull requests

`approbo pr` snapshots the pull request when you run it; run it again to fetch
newer commits. `--post` only supports GitHub and requires the GitHub CLI (`gh`).

## Diffs without repository history

When reviewing a patch outside a repository (or without its original commits),
full-file view can't fill in unchanged lines between hunks, and syntax
highlighting starts fresh at each hunk.

## git's pager

When used as git's pager, approbo only sees what git outputs, so untracked
files aren't included.

## Agents

Hook integration works with Claude Code, Antigravity, Codex, and any other
agent that provides blocking hooks through an [agent pack](agent-packs.md). For
agents without hooks, run `approbo` manually and paste the feedback back. See
[Other coding agents](other-tools.md#other-coding-agents).
