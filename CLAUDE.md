# CLAUDE.md

approbo is a Rust app for reviewing AI-written changes hunk by hunk. The review
runs as an egui window or a ratatui terminal interface and sends its feedback
back to the agent through Claude Code hooks. [CONTRIBUTING.md](CONTRIBUTING.md)
describes how the code is laid out and the rules that keep it that way.

## Working rules

- **Never commit on your own.** Leave changes uncommitted until the user asks for a
  commit, and never push unless asked.
- **Don't stage changes either.** approbo treats the git index as approved, so
  anything you stage disappears from the review window the user reviews you in.
- **Reinstall approbo after every change to the code.** The user reviews your work
  in approbo's own window, which the Claude Code hook runs from
  `~/.cargo/bin/approbo`. Run `cargo install --path .` before ending a turn that
  changed code, so the window that opens shows the new build. If the install
  fails, fix it or say so; don't end the turn on a stale binary silently.
- **Keep the docs in step with the code.** A change to a flag, key, config option,
  command, language pack or the feedback message also updates the README, the
  matching page in `site/src/content/docs/`, and the `--help` text.

## Checks

Before saying a change is done, run what CI runs:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --no-default-features --features tui -- -D warnings
cargo clippy --all-targets --no-default-features --features gui -- -D warnings
cargo test
```
