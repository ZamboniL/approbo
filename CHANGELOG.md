# Changelog

What changed in each release of approbo. Each version links to its full
release notes on GitHub. Up to 0.7.4, approbo was called **verdict**: those
releases' archives, commands and config files use that name.

## Unreleased

The first release under the name approbo.

### The rename

- verdict is now **approbo**: the binary, the commands, `.approbo.toml`,
  `.git/approbo/` and the `APPROBO_*` environment variables all use the new name.
- The docs moved to [approbo.app](https://approbo.app/docs/).
- Install with the shell or PowerShell installer, with Homebrew
  (`brew install ZamboniL/tap/approbo`), or from crates.io
  (`cargo install approbo`). Releases are published to crates.io with Trusted
  Publishing, and `approbo update` updates a `cargo install` with cargo.

### Reviewing

- Each review item gets an id that the agent answers with `approbo resolve`, and
  `approbo status` shows where a review stands.
- Line approvals stay where they are when the agent edits the rest of the file.
- Line mode has a full-width bar in the same style as the hunk's decision bar.
- The syntax theme now colors the whole window, which replaces the separate
  light and dark modes.
- Files listed in `.approboignore` are left out of reviews.

### Agents

- The rules that let an agent run approbo without asking for permission are
  now opt-in.

### Fixes

- Watch mode retries a reload that fails while a file is still being written.
- The review window no longer stalls every second during a hook review once
  many sessions are stored: the inbox's session scan stopped reading every
  session's transcript.

### Packaging

- Release archives include `THIRD-PARTY-LICENSES`, the licenses of everything
  built into the binary, and dependencies are checked with cargo-deny.

## [0.7.4] - 2026-12-18

Rebindable keys: a `[keys]` table in `config.toml`, a **Shortcuts** page in
Settings, and `verdict keys` to list them. The window is also much faster on
large diffs and under WSL2.

## [0.7.3] - 2026-12-17

A maintenance release from a full bug hunt. It fixes ways verdict could lose
your data, makes self-update and plugins safer, and fixes many smaller problems
in the window, the terminal interface, hooks and the CLI.

## [0.7.2] - 2026-12-14

The window's icon shows how many files are left to review.

## [0.7.1] - 2026-12-14

A maintenance release: self-update checks HTTPS and SHA-256 checksums, the trust
store fails safe, and many reliability fixes across the window, the terminal
interface, hooks and the diff engine.

## [0.7.0] - 2026-12-09

One shared inbox for every waiting agent turn, agent-guided tours of a change,
line-level decisions, hunk splitting and suggested edits, collapsed moved and
formatting-only hunks, a pre-stop gate, repository config and `verdict doctor`.

## [0.6.1] - 2026-12-07

Agent packs: built-in support for Claude Code, Codex and Antigravity, plus your
own agents through plugins. Session tracking is kept apart from manual reviews.

## [0.6.0] - 2026-12-04

Code navigation in both interfaces: highlight every occurrence, peek a
definition and its references, fuzzy-jump to files and symbols, and open the
file in your editor. A Command Palette and richer search.

## [0.5.0] - 2026-12-03

A resizable split diff with independent scrolling, search, soft wrap, a
whitespace toggle, text copy and an overview ruler.

## [0.4.1] - 2026-12-01

Long file names and narrow windows fit, and the bundled mono font no longer
draws ligatures.

## [0.4.0] - 2026-12-01

A redesigned review window with bundled fonts, and the turn on a tab of its own.

## [0.3.0] - 2026-11-30

Reviews never touch your files or git: verdict tracks approvals itself. The turn
panel shows what the agent did, risk flags point at suspect changes, and agents
explain their changes with notes.

## [0.2.0] - 2026-11-28

Review a session's changes after its turn, line comments, drafts that survive a
crash, native Windows support and faster syntax highlighting.

## [0.1.1] - 2026-11-26

CI and release workflows.

## 0.1.0 - 2026-11-26

The first release.

[0.7.4]: https://github.com/ZamboniL/approbo/releases/tag/v0.7.4
[0.7.3]: https://github.com/ZamboniL/approbo/releases/tag/v0.7.3
[0.7.2]: https://github.com/ZamboniL/approbo/releases/tag/v0.7.2
[0.7.1]: https://github.com/ZamboniL/approbo/releases/tag/v0.7.1
[0.7.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.7.0
[0.6.1]: https://github.com/ZamboniL/approbo/releases/tag/v0.6.1
[0.6.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.6.0
[0.5.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.5.0
[0.4.1]: https://github.com/ZamboniL/approbo/releases/tag/v0.4.1
[0.4.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.4.0
[0.3.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.3.0
[0.2.0]: https://github.com/ZamboniL/approbo/releases/tag/v0.2.0
[0.1.1]: https://github.com/ZamboniL/approbo/releases/tag/v0.1.1
