// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end workflows against the built binary: what a review shows, and what
//! submitting it records. Each workflow has its own file: `plain` for `approbo`
//! run by hand, `hook` for the Claude Code hooks, `watch` for `--watch` and
//! reloading, `nav` for Peek, Quick-Open and Open in Editor, `tracking` for
//! keeping a session's approvals and feedback straight across turns.
//! `cargo test --test review hook::` runs one of them.
//!
//! Each test builds a real repository and runs `approbo` with `APPROBO_SCRIPT`,
//! which swaps the window for a scripted review (see `src/ui/script.rs`): the
//! test reads every state the review shows and sends it decisions. The agent is
//! simulated: it edits files, runs git, and writes a transcript like Claude Code's,
//! and the hooks get the same JSON Claude Code sends.

mod harness;
mod hook;
mod nav;
mod plain;
mod tracking;
mod watch;
