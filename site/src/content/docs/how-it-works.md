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
  whole. The hunk says what the file is, its size in pixels for common image
  formats, and its size in bytes, old and new: `PNG image, 512x512 -> 640x480,
  14.2 KB -> 9.8 KB`. The agent's feedback quotes the same line. Press `O` to
  open the file in its default app; the command palette's **Open original file
  in its default app** opens the version from before the change. Under WSL the
  file opens on the Windows side, with `wslview` when it's installed. The copies
  approbo opens for old versions, and for new ones that changed on disk since the
  review loaded, are kept in an `approbo-open` folder in the system's temporary
  directory.
- In the window, a changed PNG, JPEG, GIF, WebP, BMP or ICO file is drawn under
  its hunk, over a checkerboard where it's transparent. When both versions are
  images, the buttons above them switch between:
  - **Side by side**: the original on the left, the new version on the right.
  - **Swipe**: one over the other. Drag across the picture to move the line:
    the original shows to its left, the new version to its right.
  - **Onion skin**: the new version over the original, as see-through as the
    slider next to the buttons says.
  - **Difference**: for still images of the same size. Every pixel is compared,
    and the new version is drawn in grey with the changes in red and a box
    around all of them, under a line such as `1985 pixels differ (0.2%), within
    274x12 at 517,200`, or `No pixel differs` when only the encoding changed.
    **Zoom to change** shows that box at actual size.

  Each picture's caption says how big it's drawn, such as `34%` for a
  screenshot shrunk to fit or `6x` for an icon drawn bigger. When a picture is
  shrunk, **Actual size** draws it pixel for pixel: drag to pan, and both
  versions move together. When the versions are different sizes, the bigger one
  is drawn pixel for pixel and the smaller one is scaled up to match, so both
  show the same spot at the same scale. In the swipe view, a drag that starts on the line
  moves the line instead.

  GIFs and animated WebPs play, both versions on the same clock, with **Pause**,
  **◀ Frame** and **Frame ▶** buttons and a slider to scrub through the frames,
  in every view. Big images are shrunk for drawing, animation
  frames to 640 pixels; an animation with more than 500 frames, or too many
  pixels, plays its first part, with a `+` after the frame count. Files over
  [`[preview] max_mb`](configuration.md#max_mb) aren't decoded, and
  [`[preview] images = false`](configuration.md#images) turns the previews off.
- With [`[preview] video = true`](configuration.md#video) and ffmpeg
  installed, a changed video's summary line gives its size and length, and
  says when it gained or lost its sound. The window shows five frames from each
  version, taken at the same moments of both so they compare column by column,
  spread over the longer one; past the shorter one's end, its frames say
  `ended`. What ffprobe says about each version that differs from the other,
  such as `no audio`, is in amber.
- A binary file of 1 MB or more that's new, or that grew to at least twice its
  size, gets a [`large_binary`](risk-flags.md) flag.
- In the window, a Markdown, SVG or Jupyter notebook file has a rendered view
  (see [Notebooks](reviewing.md#notebooks)): press `P`, or click
  **Rendered** in the file's header, to show the file as it renders above its
  hunks, which stay where they are to review.
  - **Markdown**: the new version as a document. A bar beside each block a hunk
    changes takes the hunk's decision colour (blue while it's undecided), as
    the legend at the top says. In a changed paragraph, heading, list item or
    table, the words added are highlighted in green and the words removed are
    struck through in red, where they were; a changed code block shows a diff
    of its lines. Blocks a hunk removed stay where they were, struck through on
    a red background, so a deletion can't be missed. Click a marked block to
    select its hunk, then decide it with the usual keys; selecting a hunk
    scrolls the view to its block. The view takes up to most of the window's
    height, then scrolls, with a fade at the bottom while there's more. In the
    split view the original is drawn beside the new version, each block level
    with its counterpart, removed words marked on the left and added ones on
    the right. Raw HTML shows as its source and images as their alt text, and
    front matter as a code block.
  - **SVG**: both versions drawn through the image preview, with the same side
    by side, swipe, onion skin and difference views, even with `[preview]
    images = false`. Text uses the system's fonts. Files the SVG points at
    aren't read; images embedded in it aren't drawn.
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

Submitting clears the draft. To discard a draft on purpose, skip the review in
the window, or quit the terminal and confirm.
