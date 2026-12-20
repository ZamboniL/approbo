---
title: "Reviewing a change"
slug: docs/reviewing
---

A review lists each changed file with its hunks underneath it. File headings
show any [risk flags](risk-flags.md) and line counts, and the file rail on the
left lets you jump between files and see your progress at a glance. One hunk is
selected at a time, and the actions below apply to it.

In the window, each action is a button on the hunk or file it acts on. In
either interface, the command palette (`Ctrl+Shift+P`) finds any action by
name, and [Keys](keys.md) lists the key for each one.

## The order of files

Files with risk flags appear first, ordered from highest to lowest severity.
Noise files (lockfiles, minified bundles, vendored code, and files with a
generated-code header) appear last and start folded.

To keep git's default path order instead, set `order = "path"` in
[`[review]`](configuration.md#review). Noise files still start folded.

## Lockfiles

A changed lockfile gets a **Dependencies** card under its name, shown even
while its hunks are folded: a line such as `1 added, 1 removed, 2 updated
(1 major), from 1 new source`, then each change, new sources and major updates
first. A *major* update is one semver allows to break things: a new major
version, or a new minor version below 1.0. The terminal lists the same changes
under the file's header, the first 12 of them.

approbo reads `Cargo.lock`, `uv.lock`, `poetry.lock`, `package-lock.json`,
`npm-shrinkwrap.json`, `yarn.lock` (classic and Berry) and `go.sum`. A package
source is new when no package in the old lockfile came from it and it isn't
the ecosystem's default registry: a git repository, or another registry. The
lockfile is flagged for both (see [Risk flags](risk-flags.md)). A manifest's
`dependency` flag names the lockfile beside it when that changed too, with the
same summary: `dependencies changed: regex = "2" · Cargo.lock: 1 added, 2
updated (1 major), from 1 new source`.

## Notebooks

In a Jupyter notebook (`.ipynb`), a hunk that only changes outputs, execution
counts or metadata, what re-running the notebook changes, counts as
mechanical: it starts collapsed, and approving mechanical hunks approves it.
Press `P` to see the notebook's cells above its hunks:

- Code cells are syntax highlighted, and a code cell whose source changed shows
  a diff of that source, so you don't have to read it as escaped JSON. New cells
  are labelled, and a removed cell shows where it was, its source struck out.
- Markdown cells are rendered.
- Each cell's text output and PNG images are drawn under it. An output that
  changed shows what it was: text as a diff, a picture before and after.
- As in a rendered Markdown file, a bar marks the cells a hunk touches, and
  clicking one selects its hunk. The split view shows the original notebook
  beside the new one.

In both interfaces, a notebook hunk's header names the cells it changes, after
its line numbers: `@@ -40,6 +40,7 @@ In [2]`, or `Markdown cell 1` for a
Markdown cell and `code cell 4` for one that hasn't run. The feedback the agent
gets names them the same way.

## Deciding on a hunk

Each hunk gets one of four decisions:

| Decision | What happens on submit |
|---|---|
| **Approve** | hides the hunk from future reviews until its code changes again |
| **Reject**, with a reason | sends your reason to the agent so it can undo or redo the hunk |
| **Comment** | keeps the hunk under review and sends your comment to the agent |
| **Ask** a question | keeps the hunk under review and asks the agent to explain it |

Choosing a hunk's current decision again clears it. Any hunk you leave
undecided comes back in the next review.

A rejection reason is optional; without one, the agent is asked to reconsider
the approach.

Two more actions sit on each hunk:

- **Split** breaks a hunk with several separate changes into smaller hunks you
  can decide one by one.
- **Suggest** opens the hunk's code in an editor so you can write the change
  you want. See [Suggesting an edit](#suggesting-an-edit).

## Deciding on a whole file

The file header has **Approve file**, **Reject** and **Comment**, which apply
to every hunk in the file at once. Approving a file folds it and moves on to
the next undecided hunk.

To clear out what's left in bulk, you can approve:

- every undecided hunk, with **Approve pending** at the bottom of the file
  rail,
- every undecided hunk in noise files,
- every undecided mechanical hunk: unchanged moved blocks, formatting-only
  hunks, reordered imports, and notebook hunks that only change outputs or
  metadata.

Mechanical hunks start collapsed under a single summary line. Click it to
expand or collapse one. A moved block that also has edited lines stays
expanded so you can see what changed inside it.

## Writing reasons, comments, and questions

Rejecting, commenting and asking open a note box. In the window it sits right
above the code; when it's empty, your saved reasons appear as chips you can
click. In the terminal it sits in the bottom bar, where you can cycle through
the saved reasons or write the note in your external editor.

To change the note later, select the hunk and open the box again. You can
customize the saved reasons with `reasons` in
[`[review]`](configuration.md#review).

## Deciding on lines

When only part of a hunk is right, decide its lines instead. In the window,
click a line number, and Shift+click another to select a range; in the
terminal, enter line mode. Then approve, reject, comment on, or suggest an edit
for just those lines.

When only some lines in a hunk are approved, only those lines fold into
approbo's baseline on submit, while rejected or undecided lines stay in the
next review. In split view, deciding a paired row updates both the old and new
side of that edit together.

Commenting on a line marks an undecided hunk as commented, while keeping an
approved hunk approved.

## Suggesting an edit

approbo never edits files on disk for you. When you want a change, reject the
hunk, comment on what needs work, or suggest the edit yourself.

**Suggest**, on a hunk or on selected lines, opens an editor prefilled with
the new code, without touching the working tree or git. Saving attaches a
**Suggested edit** card under the hunk, and the feedback carries it to the
agent as a diff block to apply.

## Views

You can change how the diff is shown at any time:

- **Full file** shows unchanged lines between hunks; **Diff only** hides them
  again.
- **Unified** or **split** (side by side) view. Drag the divider to resize the
  split panes.
- Wrap long lines instead of scrolling (window).
- Ignore whitespace-only changes.
- Find text in the diff (window).
- Fold or unfold a file.

Changed words inside a line are highlighted. To start in split view by default,
set `layout = "split"` (or `"auto"`, which switches to split when the window is
wide enough) in [`[ui]`](configuration.md#ui).

![The split view](images/split.png)

While files are still waiting for your decision, the window's icon in the
taskbar or dock shows how many (99 at most, then `9+`). The badge goes away
once every file is decided. The terminal interface has no icon, so
this is window-only.

The window takes all its colors from your syntax theme
([`[highlight] theme`](configuration.md#theme)), so the sidebar, bars and
panels match the code. Pick a light theme for a light window.

## Messages and rules

**General note & rules**, in the window's footer, holds a general message that
isn't tied to a single hunk. It appears at the top of the feedback.

**Make the note a project rule** turns the selected hunk's note into a rule
for the project, and **+ Add rule** in the same drawer writes one from
scratch. When you submit, approbo asks the agent to add the rule to
`CLAUDE.md` (the default rules file) under `## Review rules` and follow it from
then on. Set `rules_file` in [`[review]`](configuration.md#review) to use a
different file, such as `AGENTS.md`.

## Asking for a commit

Check **Commit after** to ask the agent to commit the work when you submit.
Uncheck it to cancel the request.

In an agent's session review (from the hook or `approbo session`), the agent
commits through `approbo hook --commit`:

- If there's no other feedback, the agent runs `approbo hook --commit`, which
  commits every file that session changed since its last commit (including
  files approved in earlier reviews) while leaving your own edits and other
  sessions untouched.
- If there is other feedback, the agent fixes it first without committing. Your
  next review starts with the commit request still checked, so approving the
  fixes is all it takes.

In a manual `approbo` review, the feedback asks the agent to address any notes
first and then commit with git.

Set [`commit_when_approved`](configuration.md#commit_when_approved) to `true`
to turn the commit request on automatically whenever you approve every hunk and
leave no notes. A [feedback-only review](feedback.md#feedback-only-reviews)
can't ask for a commit.

## Submitting

Submit with the button at the top right of the window, or with `Ctrl+Enter`
in either interface. The terminal can also ask for confirmation first.

Closing the window without submitting keeps your decisions as a draft for next
time. The window's skip button discards them, and so does quitting the
terminal, which asks first. See
[Unsubmitted reviews](how-it-works.md#unsubmitted-reviews).
