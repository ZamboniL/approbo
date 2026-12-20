---
title: "Your first review"
slug: docs/quick-start
---

This walk-through reviews a small change by hand, without any agent connected.
The example is a rate limiter where someone added a dependency, a debug
`println!`, and a new refill rule, but any git repository with uncommitted
changes works the same way.

1. Check what's changed:

   ```sh
   git status --short
   ```

   ```text
    M Cargo.toml
    M src/limiter.rs
   ```

   approbo shows every uncommitted change you haven't reviewed yet, including
   new untracked files.

2. Start the review:

   ```sh
   approbo
   ```

   approbo opens a desktop window when a display is available, and falls back to
   the terminal otherwise. Pass `--gui` or `--tui` to pick one explicitly. Each
   changed file appears with its hunks underneath it. `Cargo.toml` appears first
   because approbo flagged it with `dependencies changed: tracing = "0.1"`.

   ![approbo in the terminal](images/tui-demo.svg)

3. Move around. Click a file in the rail on the left, or step through hunks
   with `j` and `k`.

4. Approve the dependency. On `Cargo.toml`, click **Approve file** (or press
   `A`). The file folds away and approbo moves to the next file.

5. Reject the debug output. On the hunk that adds `println!`, choose **Reject**
   (`r`) and write a reason:

   ```text
   Remove the debug println; log through tracing if you need output here.
   ```

   The hunk is now marked rejected, with your reason shown above the code.

6. Ask about the refill rule. On the next hunk, choose **Ask** (`w`) and write
   a question. Questions keep the code as it is and ask the agent to explain
   it.

7. Submit the review with **Submit** at the top right, or `Ctrl+Enter`.

8. Check git:

   ```sh
   git status --short
   ```

   ```text
    M Cargo.toml
    M src/limiter.rs
   ```

   Nothing changed on disk or in git. approbo recorded your approval of
   `Cargo.toml`, so the next `approbo` won't show it again. The `println!` and
   the refill rule stay in `src/limiter.rs` until the agent updates them.

9. Read the feedback. approbo printed your review when it closed and saved a
   copy to `.git/approbo-feedback.md`:

   ```text
   # Code review of your changes

   The reviewer went through your diff hunk by hunk. The review changed nothing in your files or in git: every change it asks for is yours to make. Keep the approved hunks as they are. Undo or redo each rejected hunk as its reason says, and if you already committed it, commit the fix too. Address everything below.

   Summary: 1 approved, 1 rejected, 0 commented, 1 asked about, 0 not reviewed yet.
   ```

   Paste it into whichever agent wrote the code. [What the agent
   receives](feedback.md) shows the full message format.

If you close approbo before submitting, your decisions are saved as a draft and
restored the next time you open the review. To discard them instead, skip the
review in the window, or quit the terminal and confirm.
