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

Line comments, per-line decisions, and scoped suggested edits only attach to lines inside a diff hunk, not unchanged context lines shown by full-file view. Binary files can be approved or rejected as a whole, not decided or commented on line by line. Only the window draws images, and only PNG, JPEG, GIF, WebP, BMP and ICO, plus SVG and Markdown files and notebooks' PNG outputs in their rendered view (`P`); the terminal shows a one-line summary, and other formats, such as PDFs, open in their default app with `O`. Videos only get frames and their length with [`[preview] video = true`](configuration.md#video) and ffmpeg installed, and they don't play. The rendered Markdown view leaves out raw HTML, Mermaid diagrams and images, and an SVG's embedded images and the files it links to. A notebook's rendered view is read-only: decisions are made on its JSON hunks, and outputs other than text and PNG show only their type. Lockfile summaries don't read `pnpm-lock.yaml` or `Gemfile.lock` yet. Submodules aren't reviewed.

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

## Agents

Hook integration works with Claude Code, Antigravity, Codex, and any other
agent that provides blocking hooks through an [agent pack](agent-packs.md). For
agents without hooks, run `approbo` manually and paste the feedback back. See
[Other coding agents](other-tools.md#other-coding-agents).
