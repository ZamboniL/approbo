// SPDX-License-Identifier: GPL-3.0-or-later
//! What each way of running approbo does: a review by hand, the Claude Code hook,
//! and the subcommands that report on the setup.

/// `approbo agent`: what an agent pack reads from a hook's input and replies.
pub mod agent;
/// `approbo doctor`: check hooks, config, packs, plugins, and external tools.
pub mod doctor;
/// `approbo feedback`, `approbo resolve` and `approbo status`: the last review's
/// items, the agent's reply to each, and what's still waiting for review.
pub mod feedback;
/// `approbo hook`: the Claude Code hook entry point.
pub mod hook;
/// `approbo langs`, `themes`, `lang`, `plugins` and `init`.
pub mod info;
/// A review started by hand: `approbo`, `--staged`, a range, and the other sources.
pub mod manual;
/// `approbo note` and `approbo notes`.
pub mod notes;
/// `approbo pack`: what the language packs make of a change, command or output.
pub mod pack;
/// `approbo session [ID | --list]`: list or review captured Claude Code sessions.
pub mod session;
/// `approbo setup` and `approbo skill`.
pub mod setup;
/// Where a review's diff comes from besides git: commits, patches, pull requests,
/// jj, the pager and difftool.
pub mod sources;
/// `approbo update`: check for and install new releases.
pub mod update;
/// The questions `approbo setup` asks in a terminal.
pub mod wizard;
