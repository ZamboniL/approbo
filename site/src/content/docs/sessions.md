---
title: "Sessions and turns"
slug: docs/sessions
---

With your [agent's hooks](agents.md) installed, approbo tracks each
conversation separately. A session is one conversation with the agent, and a turn
is everything the agent does between your prompt and its final reply. approbo
reviews one turn at a time and routes your feedback back to the session that
wrote the code, even if you review hours later.

## Which files a turn changed

Hook reviews are separate from plain `approbo` reviews and their saved
approvals. Each session keeps its own snapshot of every file before the agent
edits it:

- When you send a prompt, approbo starts tracking the turn and delivers any
  feedback queued from an earlier review.
- Before an edit tool modifies a file, approbo saves the file's original
  contents, even if it lives in a different repository or outside git.
- Around `Bash` commands, approbo checks what changed in known repositories so
  shell-driven edits (`cargo fmt`, codegen, `rm`, `chmod`) are captured too,
  without pulling in unrelated files from branch switches or merges.
- When the agent stops, approbo diffs each file's saved starting point against
  what's on disk now. Staging, committing, or amending mid-turn can't hide
  changes from the review.

If you send follow-up messages while the agent is still working, they stay part
of the same turn. When your review sends feedback, approved hunks are folded
into the session's baseline, so the next review shows only what's still
unapproved, with your earlier notes pinned above the hunks that answer them
(see [Follow-ups](turn.md#follow-ups)).

## Reviewing after the turn is over

You don't have to review immediately while the hook is waiting. You can close
the window, let the hook time out, or quit the agent and come back later.

A bare `approbo` command always runs a manual git diff and never attaches to a
hook session. To review a recorded session later, use `approbo session`:

```sh
approbo session --list      # interactive picker (↑/↓, type to filter, Enter to open)
approbo session 4f2a9c1e    # open by session id or unique prefix
```

Session records are kept for 14 days.

## Where late feedback goes

When you submit a `approbo session` review, approbo saves a copy in
`.git/approbo-feedback.md` and sends the message back to that session:

- If the session may still be open, approbo queues the feedback and attaches it
  to the next prompt you send in that session.
- If the session has already ended, approbo resumes it with the agent's resume
  command (`claude --resume <id> <feedback>`, `codex resume <id> <feedback>`).
  Antigravity can't be resumed from outside, so its feedback waits for your next
  prompt there. From a terminal, the resumed session takes
  over that terminal; without one, approbo opens a tmux window or runs the
  `terminal` command from [`[ui]`](configuration.md#ui) (or queues the feedback
  if neither is available).

Very long feedback is saved to a file and the agent is asked to read
it from there.

## Multi-session inbox

When you run several agents in parallel across one or more repositories,
`approbo hook` opens a single shared `approbo inbox` window by default and
feeds every pending turn into it. You can also open it directly:

```sh
approbo inbox          # open the multi-session inbox
approbo inbox --list   # print pending sessions as a table
```

- Only changes inside git repositories are tracked as sessions, so agent memory
  or scratch files outside git don't clutter the inbox. If one agent turn edits
  multiple repositories (for example, `frontend` and `backend`), they stay
  grouped in one session.
- The left activity bar switches between **Files**, **Sessions**, and **Git**
  (click the active icon to collapse the sidebar; press `I` to jump to
  Sessions). **Git** shows branch commits, recent commits, history for the
  selected file, branches, and worktrees for the active repository, and lets
  you click any commit to inspect its diff read-only without losing your
  in-progress review.
- Submitting one session delivers its feedback and advances to the next pending
  turn. When a new turn arrives while you're already reviewing another session,
  approbo updates the Sessions badge without switching away from your current
  diff.
- To opt out and open a separate standalone window per hook turn, turn off
  **Route hooks to inbox** in Settings, set `inbox = false` under
  [`[ui]`](configuration.md#inbox), or set `APPROBO_INBOX=0`.
