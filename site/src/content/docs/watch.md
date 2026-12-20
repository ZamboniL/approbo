---
title: "Watch mode"
slug: docs/watch
---

Watch mode keeps a review updated while the agent (or you) is still editing
files:

```sh
approbo --watch
```

`-w` works as a short flag. Every second, approbo checks for file changes and
new approvals, reloading the diff whenever something changes (staging alone
doesn't trigger a reload). Any decision or note on a hunk whose lines didn't
change is preserved; new or edited hunks appear as undecided.

A reload keeps:

- your decisions, notes, and line comments on unchanged hunks;
- whole-file comments, folded files, and your current file selection;
- your general message and project rules.

If there's nothing to review yet, approbo waits for the first change:

```text
approbo: nothing to review yet; watching for changes
```

Agent notes written with `approbo note` also appear live, with or without
`--watch`. See [Agent notes](agent-notes.md#notes-in-an-open-review).

## What you can watch

`--watch` works for plain `approbo` reviews and `--staged`. Static sources like
commit ranges, commits, stashes, pull requests, and patches don't change, so
approbo rejects `--watch` for them.

To watch only part of a repository, pass paths after `--` (relative to your
current directory):

```sh
approbo --watch -- src/parser
```

## Reloading by hand

Reload a working-tree or staged review at any time (`Ctrl+R`) to pick up
changes by hand, keeping your decisions on unchanged hunks. In an agent's hook
review, reloading picks up only that session's files.
