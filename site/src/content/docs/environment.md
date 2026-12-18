---
title: "Environment variables"
slug: docs/environment
---

## `VERDICT_UI`

Sets the review interface: `gui` (or `window`), `tui` (or `terminal`), or
`auto` (case-insensitive). Overrides [`mode`](configuration.md#mode) in
`config.toml`, and is overridden by `--gui`, `--tui`, and `--ui`.

```sh
VERDICT_UI=tui verdict
```

## `VERDICT_DISABLE`

Disables the agent hooks when set to any value (including `0` or an empty
string), so Claude Code runs as if verdict weren't installed:

```sh
VERDICT_DISABLE=1 claude
```

verdict automatically sets this when running your configured
[`checks`](configuration.md#checks).

## `VERDICT_AUTHOR`

Default label for notes written with `verdict note` when `--author` isn't
passed. Without it, notes written inside Claude Code are labeled `Claude`, and
all others are labeled `Agent`.

## `VERDICT_SESSION`

The agent session `verdict note` files notes under, so only that session's
review shows them. Without it, verdict uses the agent's own variable
(`CLAUDE_CODE_SESSION_ID` in Claude Code, `CODEX_THREAD_ID` in Codex). See
[notes from parallel sessions](agent-notes.md#notes-from-parallel-sessions).

## `VERDICT_CLAUDE`

Command to run instead of `claude` when
[resuming an ended session](sessions.md#where-late-feedback-goes)
(`$VERDICT_CLAUDE --resume <session id> <feedback>`).

## `VERDICT_TEXT_PAGER`

Pager used by [`verdict pager`](pager.md#gits-pager) for output that isn't a
diff. Runs through the shell, so flags work. Falls back to `$PAGER`, then
`less -R` (`more` on Windows).

## `VERDICT_GUI_BACKEND`

Forces `x11` or `wayland` for the desktop window on Linux. Without it, verdict
chooses automatically (see [Platforms](install.md#platforms)).

## `GALLIUM_DRIVER`

Mesa's variable for which driver draws OpenGL. On WSL2, verdict sets it to
`d3d12` when it found that the GPU driver works (see
[Platforms](install.md#platforms)). If you set it, or `LIBGL_ALWAYS_SOFTWARE` or
`MESA_LOADER_DRIVER_OVERRIDE`, verdict keeps your choice. `GALLIUM_DRIVER=llvmpipe`
draws on the CPU.

## `VERDICT_TITLE_BAR`

Controls who draws the window title bar. Set to `system` to use your OS title
bar and borders instead of verdict's custom title bar on Linux and Windows (or
on macOS to separate the system title bar from verdict's top bar).

## `VERDICT_NO_UPDATE_CHECK`

Disables automatic background update checks and banners for that run when set
to any non-empty value (same as [`[update] check = false`](configuration.md#update)).

## `VERDICT_NO_SETUP_CHECK`

Skips the prompt to update an older Claude Code hook setup before a review when
set to any non-empty value. Also skipped automatically when `CI` is set.

## `VERDICT_SCREENSHOT` and `VERDICT_KEYS`

Development helper that opens the window, runs a sequence of keystrokes from
`VERDICT_KEYS`, saves a PNG to `VERDICT_SCREENSHOT`, and exits without
submitting or saving drafts. See
[CONTRIBUTING.md](https://github.com/ZamboniL/verdict/blob/main/CONTRIBUTING.md#scripted-screenshots)
for the key syntax.

## `VERDICT_BENCH`

Development helper that times a review in either interface, runs a fixed script
of keys and mouse-wheel scrolls, writes the timings to the JSON file it names, and exits without
submitting or saving drafts. The performance suite (`cargo bench --bench perf`)
sets it. See
[CONTRIBUTING.md](https://github.com/ZamboniL/verdict/blob/main/CONTRIBUTING.md#performance-suite)
for what it measures.

## Other variables verdict reads

| Variable | Used for |
|---|---|
| `XDG_CONFIG_HOME`, `APPDATA`, `HOME`, `USERPROFILE` | locating the [config directory](configuration.md) and agent config folders (`~/.claude`, etc.) |
| `VISUAL`, `EDITOR` | fallback external editor for `e` and `Ctrl+O` (defaults to `vi`, or `notepad` on Windows) |
| `PAGER` | fallback pager for non-diff output in `verdict pager` |
| `TMUX`, `TMUX_PANE` | detecting tmux for hook reviews and session resumes |
| `DISPLAY`, `WAYLAND_DISPLAY`, `XDG_SESSION_TYPE` | detecting the display server on Linux |
| `CLAUDECODE` | detecting when `verdict note` runs inside Claude Code |
| `CLAUDE_CODE_SESSION_ID`, `CODEX_THREAD_ID` | the session `verdict note` files notes under |
