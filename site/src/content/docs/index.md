---
title: "Introduction"
slug: docs
---

approbo is a code review tool for changes written by an AI agent. It shows the
diff one hunk (one block of changed lines) at a time so you can approve, reject,
comment on, or ask about each change. When you submit, approbo turns your notes
into one message for the agent, which makes the edits you asked for.

![approbo reviewing a change: agent notes over the hunks, a debug println rejected with a reason](images/agent-notes.png)

approbo keeps its own record of what you've approved. Approving a hunk removes
it from future reviews until that code changes again, while changes the agent
stages or commits stay in front of you until you decide on them. Rejecting a
hunk sends your reason to the agent so it can undo or redo the change, and the
next review shows what it did. A review never edits your files or touches git.
[Reviews and approvals](how-it-works.md) explains how this works in detail.

With your [coding agent connected](agents.md) (Claude Code, Codex or
Antigravity), approbo opens automatically when
the agent finishes a turn. It shows only the files that session changed, along
with your prompt and the checks the agent ran in the [Turn overview](turn.md).
When you submit, your review goes straight back as the agent's next instruction.
You can also review later, even after closing the session, and approbo still
routes your feedback back to it. See [Sessions and turns](sessions.md).

approbo also reviews diffs from anywhere else: staged changes, commit ranges,
stashes, pull requests, patch files, and Jujutsu revisions. Those reviews build
the same feedback message without tracking approvals.

You can run the same review in a desktop window or in your terminal, with the
same keys.

## Where to go next

- [Install](install.md) approbo, then try [your first review](quick-start.md).
- [Connect your agent](agents.md) so approbo opens when it stops.
- [Reviewing a change](reviewing.md) covers everything you can do during a review.
- If something goes wrong, check [Troubleshooting](troubleshooting.md).
