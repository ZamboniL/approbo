---
title: "Agent notes"
slug: docs/agent-notes
---

An agent can explain its changes while it works by leaving notes with
`approbo note`. Each note appears above the hunk it describes, alongside any
risk flags and earlier feedback. The [approbo skill](agents.md#the-skill),
installed by `approbo setup` for whichever agents you connect, teaches the agent
to do this automatically.

![Agent notes over their hunks](images/agent-notes.png)

## Writing a note

The agent passes a target and a one-line summary:

```sh
approbo note src/limiter.rs:30-33 "Refill by elapsed time instead of all at once" \
  --why "A burst right after a long idle period used to get the whole bucket back."
```

```text
approbo: note on src/limiter.rs, lines 30-33, saved
```

| Target | Where the note appears |
|---|---|
| `PATH:LINE` or `PATH:START-END` | those lines in the new version of the file |
| `PATH:LINE --old` | those lines in the old version (removed code) |
| `PATH --hunk N` | hunk `N`, numbered as in the review |
| `PATH` | the whole file |
| `--file PATH` | under the file's heading |
| `--summary` | the [Turn overview](turn.md) |

You can also add `--why TEXT` for reasoning, `--confidence low|medium|high` to
signal uncertainty, and `--author NAME` to set the label (defaults to
`$APPROBO_AUTHOR`, then the connected agent's name, otherwise `Agent`). See
[`approbo note`](cli.md#approbo-note) for every option, or
`approbo note --stdin` to add many notes at once in the
[notes file format](notes-format.md).

A line-targeted note attaches to the hunk showing those lines (or the nearest
one). Notes on files outside the diff are counted in the Turn overview.

## Guided tour

For multi-file changes, the agent can define an ordered walkthrough with
`--tour`, either one step at a time or all at once on stdin:

```sh
approbo note --tour --stdin <<'EOF'
src/limiter.rs:30-33 | Proportional refill math | Start here to see the new refill calculation.
src/handler.rs | Update the caller | Passes the elapsed duration to the limiter.
EOF
```

`--tour --stdin` also accepts a JSON array of tour steps or a full notes JSON
object with a `tour` array. When a review has tour steps, the file rail lists
them under a **Guided tour** section above the file list, a pinned bar at the
top of the diff keeps the current step's title and description visible while
you review, and you can step through the tour with `)` and `(`.

## Notes in an open review

Open reviews pick up new notes automatically within a second, without needing a
reload. Pair this with [watch mode](watch.md) to review while the agent works
and explains its changes.

Press `}` and `{` to jump between hunks that have notes.

## Answers to your questions

When you ask a question about a hunk in a session's review, the agent answers it
with [`approbo resolve ID --answered`](feedback.md#recording-what-the-agent-did),
and your question and its answer appear together as a thread above the hunk.
Outside a session, where items have no ids, the feedback tells the agent to
record its answer on those lines with `approbo note` instead: on the next review,
your question (`↺ You asked: ...`) and the agent's answer (`↳ Claude: ...`)
appear together the same way. Notes left on rejected or commented hunks appear as
replies the same way.

## Notes from parallel sessions

Every session working in a repository writes to the same notes file, so each
note, tour step and `--summary` is filed under the session that wrote it. Inside
Claude Code that's the session in `CLAUDE_CODE_SESSION_ID`, inside Codex the one
in `CODEX_THREAD_ID`, and anywhere else the one in
[`APPROBO_SESSION`](environment.md#approbo_session) if it's set. The review of a
session shows only its own notes and tour, plus notes written outside any
session; working-tree reviews show everyone's.

## Notes on files not in the review

A note about a file that isn't in the review, often one you already approved,
has no hunk to sit on. The [Turn overview](turn.md) lists these under **Notes on
files not in this review**, with the file and the reasoning.

## Listing and clearing notes

Submitting a review clears the notes it showed: those on the files it covered,
and those listed as being on files not in the review. A session's review leaves
other sessions' notes alone. You can also inspect or clear notes by hand:

```sh
approbo notes                 # list pending notes
approbo notes --json          # same, as JSON
approbo notes clear           # remove all notes
approbo notes clear PATH...   # remove notes for specific files
```

## Reading the reviewer's decisions

An agent can check what you've decided so far in an open or unsubmitted review:

```sh
approbo notes --reviewer
```

```text
Cargo.toml:4 [approve]
src/limiter.rs:15 [reject]: No debug output
```

Add `--json` for machine-readable output.

## Notes from a file

Pass `--agent-context FILE` (or `-` for stdin) to display notes from a file
alongside saved notes in any review. It uses the
[notes file format](notes-format.md), which is compatible with the Hunk review
tool's `--agent-context` files.
