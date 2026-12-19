---
title: "Troubleshooting"
slug: docs/troubleshooting
---

## approbo doesn't open when the agent stops

Start with `approbo doctor` to check your hooks, config, plugins, and external
tools at once. If hooks look fine, check these in order:

1. Confirm hooks are installed. Run `approbo setup --hooks --dry-run` to see
   what should be in your settings. Hooks installed with `--project` only apply
   to that repository.
2. Confirm your agent can find `approbo`. If the hook runs `approbo hook`,
   `approbo` must be on the `PATH` the agent sees (`which approbo`).
3. Make sure `APPROBO_DISABLE` isn't set in the agent's environment (any
   value, including `0`, disables the hooks).
4. Make sure the turn actually modified files inside a git repository.
5. If you installed the hooks mid-turn, approbo won't open for that turn; the
   next prompt starts a tracked turn.

## The review is empty, or a change is missing

- Plain `approbo` hides hunks you've already approved and committed changes.
  Run `approbo reset` to clear saved approvals, `approbo --staged` for staged
  changes, or `approbo HEAD~3..` for recent commits.
- To review a hook session's changes (including changes the agent already
  committed), run `approbo session` instead of bare `approbo`.
- Check whether you passed a `-- PATH...` filter.
- Submodules are skipped.

## The window doesn't open

- On Linux, approbo needs `DISPLAY` or `WAYLAND_DISPLAY` to open a window;
  otherwise it falls back to the terminal.
- A binary built with `--no-default-features --features tui` only includes the
  terminal interface.
- If approbo warns about missing X11 libraries on Debian/Ubuntu (important on
  WSL2 to avoid Wayland resize crashes), install `libxkbcommon-x11-0` and
  `libxcb-xkb1`.
- Set `APPROBO_GUI_BACKEND=x11` or `wayland` to force a backend, or
  `APPROBO_TITLE_BAR=system` if the custom title bar misbehaves under your
  window manager.

## The window is slow on WSL2

The window may be drawing on the CPU. approbo switches to the GPU by itself
from the second window on, when Mesa's `d3d12` driver works (see
[Platforms](install.md#platforms)). What it found is in
`~/.config/approbo/gpu.json`: `"gpu": true` and the GPU's name as the renderer
when it switched, or the reason it didn't. Delete the file to check again.

If the window misbehaves on the GPU, set `GALLIUM_DRIVER=llvmpipe` to draw on
the CPU. Any `GALLIUM_DRIVER`, `LIBGL_ALWAYS_SOFTWARE` or
`MESA_LOADER_DRIVER_OVERRIDE` you set is left alone.

## CJK characters show as boxes in the window

The desktop window looks for an installed system CJK font at startup:

| System | Fonts checked |
|---|---|
| Linux | Noto Sans CJK (`fonts-noto-cjk`), WenQuanYi Micro Hei / Zen Hei, Droid Sans Fallback |
| macOS | PingFang, Hiragino Sans, Apple SD Gothic Neo |
| Windows | Microsoft YaHei, Yu Gothic, Malgun Gothic |

Install one of these fonts and reopen approbo. The terminal interface uses
your terminal's own font.

## The terminal interface doesn't open from the hook

The agent occupies its own terminal while the hook runs, so approbo needs
somewhere else to open. Either run the agent inside tmux (3.2+ for popups) or
set `terminal` under [`[ui]`](configuration.md#terminal) in `config.toml`. See
[Use the terminal interface from the
hook](agents.md#use-the-terminal-interface-from-the-hook).

## Feedback didn't reach the agent

- If you approved everything with no notes or commit request, approbo sends no
  feedback and lets the agent finish.
- If you reviewed with `approbo session` while the session is still open,
  feedback is queued and attached to your next prompt in that session.
- If the session ended, approbo resumes it with the agent's own command
  (`claude --resume`, `codex resume`), so that command must be on your `PATH`.
- Feedback-only reviews (`--staged`, ranges, commits, PRs, patches) print the
  feedback and save it to `.git/approbo-feedback.md` for you to paste manually.

## I closed the review by accident

Run the same review again. Your decisions are restored for every file whose
contents haven't changed. See
[Unsubmitted reviews](how-it-works.md#unsubmitted-reviews).

## Wrong or missing syntax highlighting

- Run `approbo lang FILE` to see which language approbo picked.
- Run `approbo langs` to check for grammar or `[languages]` warnings at the
  bottom.
- Add a custom mapping under [`[languages]`](configuration.md#languages).
- Run `approbo themes` to verify your theme name (unknown themes fall back to
  `dark-plus`).

## `approbo pr` fails

- `could not fetch pull request`: private repositories need working git
  credentials for the remote.
- `base branch ... not found` or `merge-base` error: pass the base branch
  explicitly with `--base BRANCH`.
- `--post` fails: make sure the GitHub CLI (`gh`) is installed and signed in.
  approbo saves the failed review to `.git/approbo-review-N.json` and prints a
  retry command.

## approbo as git's pager shows plain text

git only invokes a pager when writing to a terminal. Non-diff output and diffs
larger than 16 MB are passed through to your regular pager.

## Reporting a bug

See [CONTRIBUTING.md](https://github.com/ZamboniL/approbo/blob/main/CONTRIBUTING.md#reporting-a-bug)
for what to include in an issue.
