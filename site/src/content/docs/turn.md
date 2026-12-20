---
title: "Judging the turn"
slug: docs/turn
---

A diff shows what changed, not whether it matches what you asked for or whether
anyone ran the tests. When the [agent pack](agent-packs.md#transcript) reads
session transcripts (as the built-in Claude Code and Antigravity packs do),
approbo also reads the transcript to show your prompt, the commands the agent
ran, and its final reply. This works both in hook reviews and when reviewing
later with [`approbo session`](sessions.md#reviewing-after-the-turn-is-over).

## Status at a glance

In the window, the top bar shows a **Review | Turn** switcher whenever turn
info is available. A colored dot on **Turn** summarizes the check status (green
when tests passed, amber when files were edited after the last check or earlier
feedback went unaddressed, red when a check failed). Hover over it for the full
status.

In the terminal, the top bar displays your prompt and the status directly:

```text
 ratelimit  3 hunks · +6 −2 · 3 pending · edited after last test · t: the turn
 Asked: Make the limiter refill in proportion to elapsed time
```

| Status | Meaning |
|---|---|
| `test passed` | a test ran after the agent's last edit and passed |
| `build passed, no tests run` | a build or lint passed after the last edit, with no tests run |
| `test failing` (or `build`, `lint`) | the last run of that check failed |
| `edited after last test` | the last check passed, but files were edited afterward |
| `no tests or builds run` | the agent edited files without running any test, build, or lint |

approbo recognizes test, build, and lint commands from its
[language packs](language-packs.md#commands). A command whose output shows a
failure counts as failed even if it exited 0 (for example, `cargo test | tail`).

## The turn overview

Open the Turn overview with the **Turn** tab in the top bar, and go back to
the diff with the **Review** tab.

![The Turn overview tab, showing the prompt, agent summary, test run status, and final reply](images/turn.png)

A summary strip at the top lists the state of the turn, worst issue first:
whether checks cover the current diff, how your own checks did, any unaddressed
items from your last review, and how many hunks you've decided. Below that,
sections appear only when they have content:

What you asked
: The prompt that started the turn. Follow-up turns answering your review still
  show the original prompt.

What the agent says it did
: The summary left with `approbo note --summary`, followed by each
  [note](agent-notes.md) the agent added on a hunk or file.

Notes on files not in this review
: Notes the agent left on files that aren't in the review, such as ones you
  already approved, with the file and the reasoning. Submitting the review
  clears them.

Your last review
: Earlier rejections and comments whose file the agent hasn't changed since you
  submitted them, plus your previous general message, each with the agent's
  reply if it recorded one. approbo compares the file itself, so a rejected
  change the agent reverted isn't listed, and one it never touched is, whether or
  not the file is in this review. An item the agent says it fixed, in a file it
  didn't change, is still listed here.

Files
: Every file in the review with its line counts, how many hunks you've decided,
  any sub-agent that edited it, and whether it was modified after the last
  passing check.

Did the agent check its work?
: A timeline of the files edited and commands run during the turn (including
  sub-agents), with pass/fail status on each test, build, or lint. Runs of
  three or more routine commands are folded together, and edits after the last
  passing check are marked "not checked after". In the window, the recent
  checks, failing check, and unchecked edits show first, with **Show
  everything** to expand the full list.

Your checks
: Your own [`checks`](configuration.md#checks), run in the background while you
  review. Failures are included in your feedback if you send any.

Sub-agents
: Any sub-agents that edited files during the turn.

What the agent said
: The agent's final message for the turn.

In the window, lines with an arrow (`→`) jump straight to that file or hunk in
the Review tab, and commands expand inline to show their output (with a **Copy
output** link; failures start expanded). Prompts and agent replies render as
Markdown, and wide windows place Files, checks, and sub-agents in a right-hand
column.

In the terminal, the turn panel shows the full timeline as plain text with the
last 12 lines of each failing command's output:

```text
1 file(s) edited after the last test · 0/1 hunks decided

What you asked
Make the limiter refill in proportion to elapsed time

Files
src/limiter.rs  +6 −2 · 0/1 decided · edited after the last check

Did the agent check its work?
Files were edited after the last passing test: `cargo test`. What you're reviewing hasn't been checked.
passed test: cargo test
edited src/limiter.rs  not checked after

What the agent said
The limiter now refills in proportion to the time since the last refill.
```

## Follow-ups

When your review sends the agent back to work, the next review pins your
earlier feedback above the hunk that answers it:

```text
▌ ● 1/2 @@ -13,7 +13,7 @@                                              pending
▌    ↺ F2 You rejected: Remove the debug println.
▌    ↳ ✎ Agent fixed it: Switched to tracing::debug!
```

Each item carries the id the feedback gave it. When the agent records what it
did about an item with [`approbo resolve`](feedback.md#recording-what-the-agent-did),
the reply appears right underneath (`↳`): fixed, answered, or declined with a
reason. If it pointed at where the fix is (`--at`), your item moves to that
hunk. A note the agent leaves on the same hunk shows as a reply too, so the
exchange reads like a thread. Feedback in files the agent hasn't changed since
shows up under **Your last review** in the Turn overview. Starting
a new prompt of your own clears previous follow-ups.
