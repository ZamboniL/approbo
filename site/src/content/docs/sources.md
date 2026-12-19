---
title: "Commits, ranges and stashes"
slug: docs/sources
---

Besides reviewing uncommitted changes, approbo can review anything git can
diff. These reviews are feedback only: you decide on hunks and leave comments
as usual, and submitting builds the
[feedback message](feedback.md#feedback-only-reviews) without recording
approvals.

| Command | Reviews |
|---|---|
| `approbo --staged` | staged changes (`--cached` works too) |
| `approbo HEAD~3..` | a commit range |
| `approbo show` | the latest commit against its parent |
| `approbo show a1b2c3d` | a specific commit |
| `approbo stash` | the latest stash entry |
| `approbo stash 2` | `stash@{2}` |

The feedback is printed to stdout and saved in `.git/approbo-feedback.md`.

## Ranges

Ranges follow `git diff` syntax:

| Range | Compares |
|---|---|
| `A..B` | `A` with `B` |
| `A..` | `A` with `HEAD` |
| `..B` | `HEAD` with `B` |
| `A...B` | where `B` branched off `A`, with `B` |

For example, `approbo main...feature` reviews a branch from where it diverged
from `main`. Any argument containing `..` that isn't an existing path is
treated as a range.

## Commits and stashes

`approbo show REV` accepts any revision git understands (defaulting to `HEAD`)
and diffs it against its first parent. For a merge commit, that shows
everything the merge brought into that parent.

`approbo stash N` reviews `stash@{N}`, or any stash revision you pass directly
(such as `approbo stash stash@{1}`).

## Filtering by path

Add `-- PATH...` at the end of any review command to limit it to files under
those paths (relative to your current directory):

```sh
approbo HEAD~5.. -- src/parser tests/parser.rs
```

## Other sources

- [Pull requests](pull-requests.md): `approbo pr 123`
- [Patches, git's pager and difftool](pager.md): `approbo patch`,
  `approbo pager`, `approbo difftool`
- [Jujutsu](jujutsu.md): `approbo jj`
