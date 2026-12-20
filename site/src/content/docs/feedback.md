---
title: "What the agent receives"
slug: docs/feedback
---

When you submit a review, approbo turns your decisions and notes into one
Markdown message for the agent. Every rejection, comment, and question includes
the diff hunk it refers to, so the agent sees the exact code alongside your
words.

Where the message goes depends on how you started the review:

| Review | Where the message goes |
|---|---|
| Opened by an agent's hook | sent straight back as the agent's next instruction |
| Opened with `approbo session` | sent or queued for that session ([how](sessions.md#where-late-feedback-goes)) and saved to `.git/approbo-feedback.md` |
| Any other review | printed to stdout and saved to `.git/approbo-feedback.md` |

In a review of an agent session, each item in the message has an id in brackets
(`[F3]`), which the agent uses to [record what it did](#recording-what-the-agent-did)
about it. Ids keep counting up through the session, so the agent never confuses an
item with an older one.

If there's nothing for the agent to act on (you only approved hunks or left
them undecided, wrote no notes or rules, and didn't
[ask for a commit](reviewing.md#asking-for-a-commit)), approbo sends no message
and the agent finishes its turn.

## An example

Here's the message from a review that approved `Cargo.toml`, rejected a debug
`println!`, asked a question and left a line comment on the refill rule, and
added a general note:

````markdown
# Code review of your changes

The reviewer went through your diff hunk by hunk. The review changed nothing in your files or in git: every change it asks for is yours to make. Keep the approved hunks as they are. Undo or redo each rejected hunk as its reason says, and if you already committed it, commit the fix too. Address everything below.

Summary: 1 approved, 1 rejected, 0 commented, 1 asked about, 0 not reviewed yet.

## General feedback [F1]

Add a test for the proportional refill.

## Rejected (still in your code: undo or redo each as its reason says)

### `src/limiter.rs` (1 of 2 hunks)

Hunk 1/2 @@ -15,6 +15,7 @@ [F2]

```diff
 
     /// Try to take one token.
     pub fn try_acquire(&mut self) -> bool {
+        println!("acquire: {} tokens left", self.tokens);
         self.refill();
         if self.tokens > 0 {
             self.tokens -= 1;
```

**Why it was rejected:** Remove the debug println, use the tracing crate if you need logs here.

## Questions (answer them in your reply; don't change the code for these unless the answer shows it's wrong)

### `src/limiter.rs` (1 of 2 hunks)

Hunk 2/2 @@ -26,8 +27,10 @@ [F3]

```diff
 
     fn refill(&mut self) {
         let elapsed = self.last.elapsed();
-        if elapsed >= self.refill_every {
-            self.tokens = self.capacity;
+        // Refill proportionally instead of all at once.
+        let earned = (elapsed.as_millis() / self.refill_every.as_millis().max(1)) as u32;
+        if earned > 0 {
+            self.tokens = (self.tokens + earned).min(self.capacity);
             self.last = Instant::now();
         }
     }
```

**Question:** Why milliseconds rather than the Duration itself?

**On line 33 [F4]:** This can overflow when tokens is near u32::MAX.
```diff
+            self.tokens = (self.tokens + earned).min(self.capacity);
```

## Recording what you did

Each item above has an id in brackets, like [F1]. Once you've dealt with one, record what you did with its id, and the reviewer sees your reply under the item in the next review:

```sh
approbo resolve ID --fixed "what you changed"
approbo resolve ID --answered "your answer to the question"
approbo resolve ID --declined "why you didn't do it"
```

Add `--at PATH:LINE` when the fix isn't where the item was. `approbo feedback` lists the items and what you've recorded so far.
````

## The sections

The message includes these sections in order, skipping any that are empty:

`## General feedback`
: Your overall note for the agent, from **General note & rules**.

`## New project rules`
: Rules promoted with `!`. The agent is asked to add them to your
  configured `rules_file` (`CLAUDE.md` by default) under `## Review rules` and follow them going
  forward.

`## Rejected (...)`
: Every rejected hunk (including partially rejected hunks with a `**Rejected lines:**` block) with your reason or suggested edit, or a prompt to reconsider the approach if you left the reason blank.

`## Comments (...)`
: Commented hunks, whole-file comments, line comments, and `**Suggested edit:**` diff blocks on approved or undecided hunks.

`## Questions (...)`
: Hunks you asked about. The agent is told to answer without changing the code
  unless the answer reveals a bug. Outside a session, where items have no ids,
  it's also told to record its answer with `approbo note` so it appears under
  your question next time.

`## Recording what you did`
: Only in a session's review: how to reply to each item by its id with
  [`approbo resolve`](cli.md#approbo-resolve).

`## Checks that failed`
: The last 30 lines of output from any configured
  [`checks`](configuration.md#checks) that failed. Failed checks are only
  attached when the message already has feedback to send.

`## Commit`
: Included when you asked for a commit. If there's no other feedback, it asks the
  agent to commit right away; otherwise it asks the agent to address your notes
  first.

## Recording what the agent did

Once the agent has dealt with an item, it records what it did:

```sh
approbo resolve F2 --fixed "Switched to tracing::debug!"
approbo resolve F3 --answered "Millis keep the division in integers."
approbo resolve F4 --declined "capacity is capped at 1000, so it can't overflow."
```

The next review shows the reply under your item, as a thread (see
[Follow-ups](turn.md#follow-ups)). A reply never stands in for the code: if the
agent says it fixed something in a file it didn't change again, the item is
still listed as not addressed, with the agent's claim next to it. `approbo
feedback` lists the items with what the agent has recorded so far, and
[`approbo status`](cli.md#approbo-status) shows which hunks are still waiting for
you and which items land on each.

## Feedback-only reviews

Reviews of staged changes, commit ranges, commits, stashes, pull requests,
patches, and Jujutsu revisions record no approvals. Their heading names what
you reviewed (for example, `# Code review of HEAD~3..` or
`# Code review of a patch from stdin`) and notes that the review is feedback
only.

For GitHub pull requests, `approbo pr N --post` also posts the review directly
to GitHub. See [Pull requests](pull-requests.md#post-the-review-to-github).
