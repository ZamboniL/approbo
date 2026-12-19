---
title: "Reviewing a change"
slug: docs/reviewing
---

A review lists each changed file with its hunks underneath it. File headings
show any [risk flags](risk-flags.md) and line counts, and the file rail on the
left lets you jump between files and see your progress at a glance. One hunk is
selected at a time, and every key acts on it. See [Keys](keys.md) for the full
list.

## The order of files

Files with risk flags appear first, ordered from highest to lowest severity.
Noise files (lockfiles, minified bundles, vendored code, and files with a
generated-code header) appear last and start folded.

To keep git's default path order instead, set `order = "path"` in
[`[review]`](configuration.md#review). Noise files still start folded.

## Deciding on a hunk

| Key | Decision | What happens on submit |
|---|---|---|
| `a` | approve | hides the hunk from future reviews until its code changes again |
| `r` | reject, with a reason | sends your reason to the agent so it can undo or redo the hunk |
| `c` | comment | keeps the hunk under review and sends your comment to the agent |
| `w` | ask a question | keeps the hunk under review and asks the agent to explain it |
| `x` | clear the decision | leaves the hunk undecided |
| `p` | split hunk | splits a multi-change hunk into smaller sub-hunks at internal context |
| `E` | suggest edit | opens an inline buffer prefilled with the hunk's code to send a diff block |

In the window, you can also click the buttons and **Split** / **Suggest** links on each hunk header.
Pressing a hunk's current decision key a second time clears it. Any hunk you
leave undecided comes back in the next review.

A rejection reason is optional; without one, the agent is asked to reconsider
the approach.

## Deciding on a whole file

- `A`, `R`, and `C` approve, reject, or comment on every hunk in the selected
  file at once. Approving a file folds it and moves to the next undecided hunk.
- `z` approves all undecided hunks in noise files.
- `Z` approves all undecided mechanical hunks (unchanged moved blocks, formatting-only hunks, and reordered imports).
- `Ctrl+A` approves every remaining undecided hunk.

Unchanged moved blocks, formatting-only hunks, and reordered imports start collapsed under a single summary line. Press `M` (or click the banner in the window) to expand or collapse one. Moved blocks that also have edited lines stay expanded so you can see what changed inside them.

In the window, those last two actions are also at the bottom of the file rail
(**Approve generated** and **Approve pending**).

## Writing reasons, comments, and questions

In the window, `r`, `c`, and `w` open a note box right above the code. When the
box is empty, your saved reasons appear as clickable chips. Press `Esc` to
leave the box.

In the terminal, the input box sits in the bottom bar. Press `Enter` to save,
`Esc` to cancel, `Alt+Enter` for a new line, `Ctrl+R` to cycle through your
saved reasons, or `Ctrl+O` to write the note in your external editor. Press
`Enter` or `i` on a hunk later to edit what you wrote.

You can customize the saved reasons with `reasons` in
[`[review]`](configuration.md#review).

approbo never edits files on disk for you. When you want a change, reject the hunk, comment on what needs work, or press `E` to suggest an edit so approbo sends a clean unified diff block back to the agent.

## Working on lines and suggesting edits

1. Press `v` on a hunk to enter line mode, or click a line number.
2. Move with `j` and `k`, and extend the selection with `J` and `K` (or
   Shift+click a second line number).
3. Press `a` to approve those lines, `r` to reject them (and explain why), `x` to clear their decision, `c` or `Enter` to comment, or `E` to draft a suggested edit scoped to those lines.
4. Press `Esc` to leave line mode.

When only some lines in a hunk are approved, only those approved lines fold into approbo's baseline on submit, while rejected or undecided lines stay in the next review. In split view, deciding a paired row updates both the old and new side of that edit together.

When you press `E` (in either hunk view or line mode), approbo opens an inline editor prefilled with the new-side code without touching the working tree or git. Saving attaches a `Suggested edit` diff card under the hunk and emits a `**Suggested edit:**` diff block in the feedback. In the terminal, press `Ctrl+D` or `F2` to save, `Ctrl+O` to edit in `$EDITOR`, `Ctrl+R` to reset, or `Esc` to cancel.

Commenting on a line marks an undecided hunk as commented, while keeping an approved hunk approved.

## Views

| Key | View |
|---|---|
| `f` | show the whole file, including unchanged lines between hunks |
| `s` | switch between unified and side-by-side split view |
| `W` | wrap long lines instead of scrolling (window) |
| `b` | ignore whitespace-only changes |
| `<` / `>` | resize split-view panes |
| `Ctrl+F` | find text in the diff (window) |
| `Space` | fold or unfold the selected file |

Changed words inside a line are highlighted. To start in split view by default,
set `layout = "split"` (or `"auto"`, which switches to split when the window is
wide enough) in [`[ui]`](configuration.md#ui).

![The split view](images/split.png)

While files are still waiting for your decision, the window's icon in the
taskbar or dock shows how many (99 at most, then `9+`). The badge goes away
once every file is decided. The terminal interface has no icon, so
this is window-only.

In the window, the sun/moon button in the top bar toggles between the dark
**Graphite** and light **Stone Light** themes and remembers your choice between
runs. Each mode takes its colors from its syntax theme (`theme` for Graphite,
`light_theme` for Stone Light), so the sidebar, bars and panels match the code.

## Messages and rules

Press `m` (or click **General note & rules** in the window's footer) to write a
general message that isn't tied to a single hunk. It appears at the top of the
feedback.

Press `!` to promote the selected hunk's note into a project rule (or click
**+ Add rule** in the feedback drawer). When you submit, approbo asks the agent
to add the rule to `CLAUDE.md` under `## Review rules` and follow it from then
on. Set `rules_file` in [`[review]`](configuration.md#review) to use a
different file, such as `AGENTS.md`.

## Asking for a commit

Press `o` (or check **Commit after** in the window) to ask the agent to commit
the work when you submit. Press `o` again to cancel the request.

In a Claude Code session review (from the hook or `approbo session`), the agent
commits through `approbo hook --commit`:

- If there's no other feedback, the agent runs `approbo hook --commit`, which
  commits every file that session changed since its last commit (including
  files approved in earlier reviews) while leaving your own edits and other
  sessions untouched.
- If there is other feedback, the agent fixes it first without committing. Your
  next review starts with the commit request still checked, so approving the
  fixes is all it takes (press `o` if you change your mind).

In a manual `approbo` review, the feedback asks the agent to address any notes
first and then commit with git.

Set [`commit_when_approved`](configuration.md#commit_when_approved) to `true`
to turn the commit request on automatically whenever you approve every hunk and
leave no notes. In a [feedback-only review](feedback.md#feedback-only-reviews),
`o` does nothing.

## Submitting

| Interface | Submit | Submit with confirmation | Leave without submitting |
|---|---|---|---|
| Window | `Ctrl+Enter`, `Ctrl+S`, or the top-right button | | the skip button, or close the window |
| Terminal | `Ctrl+S` or `Ctrl+Enter` | `S` | `q` or `Ctrl+C` |

On macOS, `Cmd` works in place of `Ctrl`. Closing the window saves your
decisions as a draft; skipping (or pressing `q` then `y` in the terminal)
discards them. See [Unsubmitted reviews](how-it-works.md#unsubmitted-reviews).
