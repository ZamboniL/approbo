---
title: "Reviews and approvals"
slug: docs/how-it-works
---

When you run a plain `approbo`, it compares your current files against `HEAD`
plus any hunks you've already approved. In practice, that means you see every
uncommitted change you haven't signed off on yet, including staged changes and
new untracked files. Once a change is committed, `HEAD` moves forward and it
leaves the review.

Reviews opened by agent hooks work slightly differently: they track the files
that specific session edited, even if the agent commits them mid-turn. See
[Sessions and turns](sessions.md).

## What submitting does

A review never edits your files, stages changes, or creates commits. Those
always stay in your and the agent's hands. Submitting does two things: it
records your approvals and builds the feedback message for the agent.

| Decision | On submit | In the next review |
|---|---|---|
| Approved | saved as reviewed | hidden, until that code changes again |
| Rejected | your reason goes to the agent | still shown, unless the agent changed it |
| Commented or asked about | your note goes to the agent | still shown |
| Undecided | nothing recorded | still shown |

The agent makes every change you ask for. If it ignores a rejected hunk, that
hunk stays in the next review so you can tell right away. A line comment on an
approved hunk keeps the approval while still sending the comment to the agent.

approbo never commits on its own, though you can ask the agent to commit when
you submit (see [Asking for a commit](reviewing.md#asking-for-a-commit)).

## How long an approval lasts

Approvals stick around as long as the file in `HEAD` hasn't changed. As soon as
a commit, reset, rebase, or branch switch updates that file in `HEAD`, approbo
drops the saved approval and compares against the new `HEAD` again.

If you want to clear all saved approvals and review the full diff from `HEAD`
again, run [`approbo reset`](cli.md#approbo-reset).

## Feedback-only reviews

Reviews of staged changes, commit ranges, single commits, stashes, pull
requests, patches, Jujutsu revisions, and git's pager all work the same way,
except they don't save approvals. Submitting builds the feedback message and
leaves everything else untouched. See [Commits, ranges and stashes](sources.md).

## Renames, binaries, symlinks, and file modes

- Renamed files are paired automatically and shown as one file with only the
  edits made during the move. Approving any hunk approves the rename; rejecting
  all of them asks the agent to move the file back.
- Binary files appear as a single hunk that you can approve or reject as a
  whole.
- Symlinks are shown by their target path.
- File mode changes (such as making a script executable) get their own hunk at
  the top of the file so you can approve or reject them separately from the
  contents.
- Empty created or deleted files appear as a single hunk.
- Submodules are skipped.

## Unsubmitted reviews

approbo saves your in-progress decisions and comments automatically (see
[Files approbo keeps](files.md)). If you close the window, lose your terminal,
or let a hook time out, reopening the same review restores your decisions for
every file whose contents haven't changed.

Submitting clears the draft. To discard a draft on purpose, click the skip
button in the window, or press `q` in the terminal and confirm with `y`.
