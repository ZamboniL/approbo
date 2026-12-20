---
title: "Configuration"
slug: docs/configuration
---

approbo reads `config.toml` from its config directory:

| System | Config directory |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/approbo` (or `~/.config/approbo`) |
| Windows | `$XDG_CONFIG_HOME/approbo` (or `%APPDATA%\approbo`) |

Run `approbo langs` to see the exact path, or `approbo init` to create the
directory with an example `config.toml` (it never overwrites an existing file).

To change common settings without editing TOML by hand, run
[`approbo setup`](cli.md#approbo-setup) or press `,` in the window to open
Settings. Both preserve your comments and formatting.

Every setting is optional, and any list setting also accepts a single string.
If `config.toml` has a syntax error, approbo ignores the file and `approbo
langs` prints the error.

```toml
version = 1

[ui]
mode = "auto"
layout = "unified"
tmux = "popup"
terminal = ["wezterm", "start", "--"]
editor = "code"
inbox = true

[review]
order = "risk"
diff_algorithm = "histogram"
noise = ["docs/api/**"]
noise_defaults = true
reasons = ["Needs a test", "Too clever: simplify it", "Out of scope for this task"]
checks = ["cargo test"]
rules_file = "CLAUDE.md"
commit_when_approved = false

[highlight]
theme = "dark-plus"

[languages]
"*.mdx" = "markdown"
"docker/**/*.env" = "shellscript"

[keys]
approve = "y"

[preview]
images = true
max_mb = 32
video = false

[update]
check = true
```

## `[ui]`

### `mode`

Which interface reviews open in. Default `"auto"`.

| Value | Interface |
|---|---|
| `"auto"` | desktop window when a display is available, otherwise terminal |
| `"gui"` or `"window"` | desktop window |
| `"tui"` or `"terminal"` | terminal |

`--gui`, `--tui`, `--ui`, and `APPROBO_UI` override this setting.

### `layout`

How hunks are shown when a review opens. Default `"unified"`.

| Value | Layout |
|---|---|
| `"unified"` | single column with removed and added lines together |
| `"split"` | old and new versions side by side |
| `"auto"` | split when the window or terminal is wide enough, unified otherwise |

You can still switch between unified and split view during a review.

### `tmux`

Where an agent's hook opens the terminal interface when the agent runs inside
tmux. Default `"popup"`.

| Value | Where |
|---|---|
| `"popup"` | a popup over the agent's pane (requires tmux 3.2+) |
| `"split"` | a side pane next to the agent |
| `"window"` | a new tmux window |

See [Use the terminal interface from the
hook](agents.md#use-the-terminal-interface-from-the-hook).

### `terminal`

Command used to launch a terminal emulator when opening a terminal review from
a hook outside tmux, resuming an ended session without a terminal, or launching
a terminal editor (`nvim`, `vim`, `hx`) from the desktop window. No default.

```toml
terminal = ["wezterm", "start", "--"]
# terminal = ["kitty"]
# terminal = ["gnome-terminal", "--wait", "--"]
```

A single string is split on spaces, so `terminal = "wezterm start --"` also
works.

### `editor`

External editor used by **Open in editor**, which opens the current file at
the selected line. Falls back to `$VISUAL`, then
`$EDITOR`.

approbo automatically passes the right line-number flag for common editors
(`code`, `cursor`, `zed`, `subl`, `nvim`, `vim`, `hx`, `nano`, `emacs`, `idea`,
`rustrover`, and other JetBrains IDEs). For anything else, use a template with
`{file}` and `{line}`:

```toml
editor = "code"
# editor = "my-editor --open {file} --line {line}"
```

Wrap paths containing spaces in quotes inside a single-quoted TOML string
(`editor = '"/opt/My Editor/bin/editor" --goto "{file}:{line}"'`). On Windows,
backslashes don't need escaping.

### `inbox`

Route `approbo hook` Stop turns into a single shared
[`approbo inbox`](sessions.md#multi-session-inbox) window instead of opening a
new window per agent turn. Default `true`.

When `inbox = true` and no `approbo inbox` window is open yet, the first hook
launches one on demand and later hooks feed into it. Set `inbox = false` (or
turn off **Route hooks to inbox** in Settings, or set `APPROBO_INBOX=0`) to
open a separate standalone review window per turn.

## `[review]`

### `order`

How files are ordered in a review. `"risk"` (default) puts files with
[risk flags](risk-flags.md) first (highest severity first) and noise files
last. `"path"` keeps git's path order.

### `diff_algorithm`

Line-diffing algorithm used to cut files into hunks. Default `"histogram"`.

| Value | Behavior |
|---|---|
| `"histogram"` | anchors on the lowest-frequency lines (matches `git diff --histogram`) |
| `"patience"` | anchors strictly on lines that appear once in both versions |
| `"myers"` | shortest edit script (matches git's classic default) |

Changing this in Settings recomputes hunks in the open review and keeps
decisions on hunks whose lines didn't change.

### `noise`

Extra path globs (relative to the repository root) to treat as noise. Default
`[]`. Noise files sort last, start folded, and can be approved in one go. To leave files out of reviews entirely, list them in
[`.approboignore`](#leaving-files-out-with-approboignore).

```toml
noise = ["docs/api/**", "**/*.snap"]
```

### `noise_defaults`

Whether built-in lockfiles, generated files, and vendored paths from
[language packs](language-packs.md) also count as noise. Default `true`.

### `reasons`

Saved reasons and comments to pick from (clickable chips in the window, cycled
through in the terminal). Defaults to six built-in prompts; set `reasons = []`
to disable them.

### `checks`

Shell commands run in the background when a working-tree review opens. Default
`[]` (`check` also works as the key name).

```toml
checks = ["cargo test", "cargo clippy -- -D warnings"]
```

Commands run sequentially in the repository root through `sh -c` (`cmd /C` on
Windows). Results appear in the [Turn overview](turn.md#the-turn-overview), and
the last 30 lines of any failure are attached to your feedback if you send any.
Closing the review stops any still-running check.

### `rules_file`

File (relative to the repository root) where the agent is asked to add project
rules promoted with `!` under a `## Review rules` heading. Default
`"CLAUDE.md"`.

### `commit_when_approved`

Automatically turns on the [commit request](reviewing.md#asking-for-a-commit)
once every hunk is approved and there are no rejections, comments,
questions, messages, or rules. Default `false`. Changing the request yourself overrides it
for the rest of the review.

### `gate`

Controls the pre-stop gate for hook reviews. Default `"off"`.

| Value | Behavior |
|---|---|
| `"off"` or `false` | open the review immediately |
| `"high"` or `true` | bounce the agent back before opening the review when an unexplained high-severity [risk flag](risk-flags.md) is found |
| `"medium"` | bounce on unexplained medium- or high-severity risk flags |

A flag counts as explained once the agent adds a [`approbo note`](agent-notes.md)
on that hunk or file.

### `gate_max_bounces`

Maximum number of automatic pre-stop gate bounces per turn before approbo opens
the review anyway. Default `1`. Set to `0` to disable bouncing.

## `[highlight]`

### `theme`

Syntax highlighting theme for the code. Default `"dark-plus"`. Run
`approbo themes` to list available themes. See
[Syntax highlighting](highlighting.md). In the window, the theme colors the
whole interface, not just the code: the sidebar, bars, panels and text take its
background and foreground colors, and a light theme gives a light window.

## `[languages]`

Custom file-to-language mappings, similar to VS Code's `files.associations`.
Globs without `/` match the file name; globs with `/` match the path from the
repository root. Longest matching glob wins.

```toml
[languages]
"*.mdx" = "markdown"
"Justfile" = "make"
"docker/**/*.env" = "shellscript"
```

See [Choose a file's language](highlighting.md#choose-a-files-language) for
valid values.

## `[keys]`

Rebinds the review's keyboard shortcuts, in both the window and the terminal.
Each key is an action name and the keys that should do it now: one string, or
a list. `approbo keys` lists every action name with the keys it has.

```toml
[keys]
approve = "y"
next = ["j", "Down"]
submit = "Ctrl+Enter"
quit = []
```

A rebound action loses its default keys, so `approve = "y"` means `a` stops
approving. A key you give an action stops doing whatever it did by default, so
`next = ["s"]` leaves split view without a key. An empty list (`quit = []`)
leaves the action with no key at all.

Write a key the way the help shows it:

- a letter, digit or punctuation key: `a`, `0`, `/`. Case matters: `A` is
  Shift+a, and so is `Shift+a`.
- `Ctrl+` before any key, for example `Ctrl+S`. After `Ctrl+`, case doesn't
  matter, so write `Shift+` for Shift: `Ctrl+Shift+P`. On macOS `Cmd` works the
  same way, and you can write `Cmd+S` too.
- a named key: `Enter`, `Esc`, `Tab`, `Shift+Tab`, `Space`, `Up`, `Down`,
  `Left`, `Right`, `Home`, `End`, `PageUp`, `PageDown`.

Line mode's own keys (`j` / `k`, `J` / `K`, `h` / `l`, `c`, `Enter` and `Esc`
while you pick lines) can't be rebound, and neither can the keys inside a text
box. The help (`?`), the command palette and the terminal's hint bar show the
keys you set.

approbo skips an entry it can't read, such as an unknown action or key, and
says why on stderr when the review opens. `approbo doctor` lists the same
problems. You can also rebind keys in the window's Settings, under
**Shortcuts**: click an action's key and press the new one.

## `[preview]`

How the window shows changed binary files. The terminal interface shows each
one's summary line, such as `PNG image, 512x512 -> 640x480, 14.2 KB -> 9.8 KB`,
whatever these say.

### `images`

Whether the window draws changed PNG, JPEG, GIF, WebP, BMP and ICO files under
their hunk. Default `true`. With both versions it shows them side by side, or
over each other with a swipe, an onion skin or a difference view; GIFs and
animated WebPs play. See [Renames, binaries, symlinks, and file
modes](how-it-works.md#renames-binaries-symlinks-and-file-modes). You can also
turn it off in Settings, under **Image previews**. The rendered view of a
Markdown, SVG or notebook file (`P`) shows either way.

### `max_mb`

The size, in megabytes, above which a version isn't decoded: the hunk says it's
too big to preview. Default `32`. In Settings it's **Image preview limit (MB)**,
under **Image previews**; it takes a whole number of at least 1.

### `video`

Whether approbo runs ffprobe and ffmpeg on changed MP4, QuickTime, WebM,
Matroska and AVI files. Default `false`, because it runs those tools on files
the agent wrote. When it's on:

- the summary line, in both interfaces and in the feedback the agent gets,
  adds the video's size in pixels and its length, and whether its sound changed:
  `MP4 video, 640x360 -> 1280x720, 6.0 s -> 4.0 s, aac -> no audio, 94.4 KB -> 1.6 MB`;
- the window shows five frames from each version, taken at the same moments,
  spread over the longer one, under a line with its codec, frame rate and
  audio, what differs from the other version in amber.

Each run gets 10 seconds and is stopped after that. If ffmpeg or ffprobe can't
be found, the summary line says to install ffmpeg. In Settings it's **Video
previews**.

### `ffmpeg`

The path to ffmpeg, when it isn't on `PATH`, such as
`"/opt/homebrew/bin/ffmpeg"`. ffprobe is looked for in the same folder. In
Settings it's **ffmpeg path**.

## `[update]`

### `check`

Whether to check for a new version in the background once a day and show update
notices. approbo checks GitHub Releases, or crates.io if you installed it with
`cargo install approbo`. Default `true`. Set `check = false` (or click **Stop seeing this** in
the app) to turn off automatic checks; `approbo update` still works on demand.

## Per-repository `.approbo.toml`

You can commit a `.approbo.toml` file at the root of a repository to share
`[review]` settings with everyone working on that repo. Settings in
`.approbo.toml` layer on top of your global `config.toml`:

- `noise` globs are added to your global `noise` list (unless `noise_defaults =
  false`, which replaces it).
- `noise_defaults`, `reasons`, `rules_file`, `order`, and
  `commit_when_approved` override your global values.
- `checks` are ignored until you trust the repository with `approbo trust`.

Because `checks` runs shell commands, approbo records the exact list of
commands you trusted in `trusted.json` inside your config directory. If a
commit changes or adds a check in `.approbo.toml`, approbo skips repo checks
again until you run `approbo trust`. Run `approbo trust --revoke` to remove
trust, or `approbo trust --list` to see every trusted repository.

If approbo can't read `trusted.json` (say a hand edit left invalid JSON), it
trusts no repository's checks, and `approbo trust` stops with an error rather
than overwriting the file. Fix the file, or delete it to start over with no
trusted repositories.

## Leaving files out with `.approboignore`

A `.approboignore` file lists files that never show up in a review, in the same
syntax as `.gitignore`. Put one at the root of a repository, in any directory
below it, or both:

```gitignore
# Generated, and checked by CI instead
*.lock
/docs/api/
**/__snapshots__/
# but still review this one
!package-lock.json
```

Each pattern matches paths relative to the directory its file is in: `#` starts
a comment, `!` brings back a file an earlier pattern left out, a trailing `/`
matches only directories, and a pattern with a `/` at the start or in the middle
matches from that directory only, while one without matches at any depth below
it. When several files have a matching pattern, the one closest to the path
decides, so `web/.approboignore` can bring back with `!` what the root's file
leaves out; within one file, the last matching pattern decides. As in git, a
file inside a left-out directory can't be brought back with `!`, and a
`.approboignore` inside it isn't read; leave out `dir/*` instead of `dir/` to
bring files back.

It applies to every review of the repository's changes: plain `approbo`,
`--staged`, commit ranges, `approbo show`, pull requests, and the reviews the
agent hooks open. When every file the agent changed is left out, the Stop hook
doesn't open a review at all. Diffs read from a patch, a pager, `difftool` or
`jj` aren't filtered. approbo reads the files from the working tree, so a change
to one takes effect on the next review or reload, and each file is reviewed like
any other unless it lists itself.

Unlike [`noise`](#noise), which sorts files last and folds them, a left-out
file is gone from the review: it can't be approved, and nothing about it reaches
the agent.

## Config versions and migration

Config files use `version = 1`. Configs written by 0.x versions without a
`version` field (or using the older `check` spelling in `[review]`) continue to
work. Run `approbo doctor --fix` to add `version = 1` and rename `check` to
`checks` while keeping your comments and formatting.

## See also

- [Environment variables](environment.md)
- [Files approbo keeps](files.md)
