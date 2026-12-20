# Contributing to approbo

Bug reports, fixes, docs and new features are all welcome. This file is for
contributors: how to report a problem, how the code is laid out, the rules that
keep it that way, and what a pull request needs. How to use approbo is in the
[docs](https://approbo.app/docs/).

## Reporting a bug

[Open an issue](https://github.com/ZamboniL/approbo/issues/new/choose) with the
bug report form. It asks for:

- what you ran, what happened, and what you expected instead, with a small
  repository or diff that shows it if you can make one;
- the output of `approbo doctor`, run in the repository where it happens (it
  includes the approbo version);
- your platform (OS, and whether it's WSL2, X11 or Wayland) and which interface
  you used (`--gui` or `--tui`);
- how approbo started: by hand, or from an agent's hook. For hook problems,
  the agent's version (`claude --version`) and the `hooks` section of its
  settings;
- for highlighting problems, the file's language (`approbo lang FILE`), any
  warnings `approbo langs` prints for it, and the extension the grammar came from.

For a security problem, don't open an issue: report it privately as
[SECURITY.md](SECURITY.md) describes.

## Before you start on a change

Small fixes (bugs, typos, docs) can go straight to a pull request. For bigger
changes, such as a new feature, config option or key binding, or a change to the
feedback message, we'd rather you open an issue first, so we can agree on the
approach before you write it.

## Setting up

You need `git`, Rust 1.95 or newer (edition 2024) and a C compiler, which builds
the zstd library the highlighter uses. On Linux, the window's X11 path also needs
`libxkbcommon-x11-0` and `libxcb-xkb1`.

```sh
git clone https://github.com/ZamboniL/approbo
cd approbo
cargo build
cargo run -- .         # review this checkout's own unreviewed changes
cargo run -- --tui .   # the same, in the terminal
```

To try the Claude Code hooks with your build, run `cargo install --path .` and
then `approbo setup --hooks`. `setup` writes the full path of the binary into the hooks
when it isn't the `approbo` on your `PATH`.

## How the code is organized

| Path | What it does |
|---|---|
| `src/main.rs` | argument parsing, the `--help` text, dispatch to a command |
| `src/agents/` | the agent packs, one TOML file per agent (`claude.toml`, `antigravity.toml`, `codex.toml`): hook input pointers, event and tool mappings, reply templates, session resume, setup layout, and transcript reader. `mod.rs` reads them, and each must be listed in its `BUILTIN`. The format is in [agent-packs.md](site/src/content/docs/agent-packs.md). |
| `src/commands/` | each way of running approbo: `manual.rs` (a review started by hand), `sources.rs` (where its diff comes from: `show`, `pr`, `patch`, `pager`, `difftool`, `jj`), `hook.rs` (the agent hook protocol), `notes.rs` (`note`, `notes`), `feedback.rs` (`feedback`, `resolve`, `status`), `setup.rs` (`setup`, `skill`, and the skill's text), `wizard.rs` (the questions `setup` asks in a terminal), `pack.rs` (`pack`), `agent.rs` (`agent`), `info.rs` (`langs`, `themes`, `lang`, `plugins`, `init`) |
| `src/git.rs` | a thin wrapper over the `git` CLI |
| `src/base.rs` | what a plain `approbo` compares the working tree with: `HEAD` and the approved versions of files (`.git/approbo/approved.json`) |
| `src/diff/` | the diff under review: its types (`mod.rs`), reading it from git (`load.rs`) or a patch (`patch.rs`), cutting it into hunks (`hunks.rs`), recording approvals (`apply.rs`), the feedback message (`feedback.rs`) |
| `src/review.rs` | review state shared by both interfaces: decisions, selection, folds, line mode, submitting |
| `src/nav.rs` | code navigation shared by both interfaces: the identifiers in a line or hunk, Quick-Open's items, query and selection, the Peek popup's state and the search behind it, and how to launch the external editor |
| `src/search.rs` | the in-diff search shared by both interfaces: compiling the query, finding the matching lines, and the current match |
| `src/rail.rs` | the file rail shared by both interfaces: its filters, tree mode and closed directories, and the rows it shows |
| `src/preview/` | binary files, for both interfaces: what a file is from its first bytes and the hunk's one-line summary (`mod.rs`), opening a file in its default app (`open.rs`), which files have a rendered view and an SVG's size (`render.rs`), a lockfile's dependency changes (`lock.rs`), a notebook's cells and which of its JSON lines a person wrote (`notebook.rs`), what ffprobe and ffmpeg say about a video (`video.rs`), and the `[preview]` table (`config.rs`) |
| `src/draft.rs` | saving unsubmitted reviews and restoring them |
| `src/session.rs` | per-session turn snapshots, and what a session's transcript says it touched |
| `src/turn.rs` | reading a Claude Code transcript: the prompt, the commands the agent ran and whether they passed, sub-agents |
| `src/brief.rs` | the Turn overview / turn panel sections, shared by both interfaces: each line can carry a link to a file or hunk and a command's output |
| `src/hook_session.rs` | global per-session hook state: `PreToolUse`/`PostToolUse` pre-edit snapshots, cross-repo diff loading, session approvals, listing, and late feedback delivery for `approbo session` |
| `src/followup.rs` | carrying the last review's feedback to the next review of the same session |
| `src/status.rs` | where a session's review stands for the agent (`approbo status`): what's approved, what's waiting, and the last review's items on each hunk |
| `src/checks.rs` | running the reviewer's `checks` in the background |
| `src/notes.rs` | the agent's notes: the file format, placing notes on hunks, picking up new ones live |
| `src/watch.rs` | watch mode: noticing that the diff under review changed |
| `src/github.rs` | turning a review into a GitHub pull request review |
| `src/ignore.rs` | `.approboignore`: the files every review leaves out, matched in `.gitignore`'s syntax |
| `src/store.rs` | where approbo keeps its state (`.git/approbo`), written atomically |
| `src/config.rs` | the `[review]` table of `config.toml` |
| `src/risk.rs` | the risk flags, and the checks that hold for any file (secrets, TODO markers, paths, deletions, callers) |
| `src/plugins.rs` | the user's plugins in the config dir's `plugins/`, and the packs they add |
| `src/packs/` | the language packs, one TOML file per language. `mod.rs` reads them, and each must be listed in its `BUILTIN`. The format is in [language-packs.md](site/src/content/docs/language-packs.md). |
| `src/highlight.rs` | the language and theme registry, and user grammars, themes and extensions |
| `src/langs.rs` | which file gets which grammar, beyond what giallo knows |
| `src/tm.rs` | reading TextMate grammars and VS Code themes |
| `src/ui/` | choosing and starting the interface (`config.rs`, `mod.rs`, `launch.rs`), the shared keymap, help and Command Palette (`keys.rs`), the background highlighter, and the scripted review the workflow tests drive (`script.rs`) |
| `src/ui/gui/` | the egui window: `diff.rs` and `hunk.rs` draw the review, `code.rs` the code rows, `panels.rs` the top bar, Turn tab, file rail and footer drawers, `markdown.rs` the Markdown in the Turn tab, `theme.rs` the palette drawn from the syntax theme and bundled Geist fonts, `wordmark.rs` the top bar's *Approbo*, drawn from the same outline as the site's, `widgets.rs` the Ledger controls, `capture.rs` the scripted screenshots, `preview.rs` the image previews under binary hunks (and SVGs' rendered view) and the threads that decode them (its headless benchmark in `preview/bench.rs`), `rendered.rs` a Markdown file's or notebook's rendered view (its headless benchmark in `rendered/bench.rs`), `headless.rs` the frames those benchmarks draw with no window, `glide.rs` the diff's smooth mouse-wheel scrolling |
| `src/ui/tui/` | the ratatui terminal interface: `rows.rs` lays out the review, `render.rs` draws it, `draw.rs` the bars and panels, `input.rs` handles keys and the mouse, `tty.rs` owns the terminal |
| `src/gpu.rs` | on WSL, finding out in a throwaway process whether Mesa's `d3d12` GPU driver works, and choosing it at startup when it does |
| `src/perf.rs` | bench mode (`APPROBO_BENCH`): the key script both interfaces run, and the timings they write; the terminal's side is `ui/tui/bench.rs`, the window's `ui/gui/bench.rs` |
| `benches/perf.rs` | the performance suite, which runs bench mode on large diffs and compares with a saved baseline |
| `scripts/screenshots.py` | retakes the README and docs screenshots (see [Scripted screenshots](#scripted-screenshots)) |
| `tests/` | `review/` runs whole review workflows against the built binary, one file per workflow (`plain.rs`, `hook.rs`, `watch.rs`, `nav.rs`, `tracking.rs`) on a shared `harness.rs`, `packs.rs` runs the language pack cases in `tests/packs/`, `agents.rs` runs the agent pack cases in `tests/agents/`, and `workflows.rs` checks the actions lockfile |

## Rules that keep it this way

- Review behavior belongs in `review.rs`. The window and the terminal are two
  views of the same review, so a new action or decision rule goes in `review.rs`
  and is then wired into both `ui/gui/` and `ui/tui/`. A feature that only works
  in one interface needs a good reason, written in the pull request.
- Keys are the same in both interfaces. The bindings and their help live in
  `ui/keys.rs`, and both interfaces build their help from it. A new or changed
  key goes there (`DEFAULTS` for the key, `ACTIONS` for the name `[keys]` rebinds
  it by, `HELP` and `PALETTE` for the help), in
  [keys.md](site/src/content/docs/keys.md), and in the terminal's hint bar
  (`normal_hint` in `ui/tui/draw.rs`, by command, so it follows `[keys]`).
- Git goes through `git.rs`, which calls the `git` CLI. Don't add libgit2 or
  another git library.
- A review never changes the user's files, git's index or HEAD. Submitting only
  records approvals (`.git/approbo/approved.json`) and builds the feedback;
  the agent makes every change, project rules included. Keep it that way.
- Both interfaces have to build alone. `gui` and `tui` are Cargo features, and
  people build without the window (`--no-default-features --features tui`). Put
  interface-specific code behind the matching `#[cfg(feature = ...)]`.

## Tests

Unit tests live in a `#[cfg(test)]` module at the bottom of each file. Tests that
touch git build real repositories in a temporary directory, with the helpers in
`src/testutil.rs`: `repo` makes a repository, `git` runs a command in it, and
`temp_dir` makes a scratch directory. Follow that pattern for anything that
touches git.

Add tests when you change how diffs are parsed, how decisions are applied, the
feedback message, session tracking or grammar conversion. A bug fix should come
with a test that fails without it.

`tests/review/` checks what a review shows and what submitting it records, end
to end. Each workflow has its own file: `plain.rs` for `approbo` run by hand,
`hook.rs` for the Claude Code hooks, `watch.rs` for `--watch` and reloading,
`nav.rs` for Peek, Quick-Open and Open in Editor, and `tracking.rs` for keeping a
session's approvals and feedback straight across turns.
`cargo test --test review hook::` runs one of them. Each test builds a
repository with its own home directory, plays the agent (it edits files, runs git
and writes a transcript like Claude Code's), and runs the built `approbo` with
`APPROBO_SCRIPT=DIR`. That variable swaps the window for a scripted review: approbo
writes every state the review shows to `DIR/shown.jsonl` and takes its decisions
from `DIR/commands`. The commands are listed in `src/ui/script.rs`. When you change
which files or lines a review shows, what an approval records, or what the
navigation commands find or launch, add a test to the workflow it belongs to.

A change to how a session tracks approvals, numbers or places feedback items, or
reports its status gets a scenario in `tracking.rs`, ending each turn with its
`check`: it fails when `approbo status`, a review of the session opened by hand
and `approbo feedback` disagree about what's approved, what's waiting, and where
each item lands.

Peek searches with `rg` when it's installed and with `git grep` when it isn't.
The unit tests in `src/nav.rs` run both on the same repository and expect the same
lines, so a change to either search has to keep them in step. The `rg` test
skips itself on a machine without `rg`.

Each language pack has a file of cases in `tests/packs/`, named after it. A case
is a change to one file and exactly the flags it should raise. The format is in
[`tests/packs/README.md`](tests/packs/README.md). `cargo test` runs every case as
its own test and fails if a pack has no case file. When you add or change a
pattern, add a case it should flag and a similar one it shouldn't.

Each agent pack has a file of cases in `tests/agents/`, named after it. A case is
a hook's JSON input and what approbo should read from it, a reply and exactly what
approbo prints, or a resume command. The format is in
[`tests/agents/README.md`](tests/agents/README.md). `cargo test` runs every case as
its own test, through `approbo agent`, and fails if a pack has no case file or
leaves one of its events, tools or replies without a case.

### Tests on Windows

CI runs the tests on Windows too, and these are the things that have broken
there:

- Windows gives the main thread 1 MiB of stack. `build.rs` raises it to 8 MiB,
  as on Linux, because highlighting some grammars needs more in a debug build.
  Spawned threads get Rust's default of 2 MiB on every platform, so a thread that
  highlights needs the 8 MiB that `spawn_highlighter` gives its thread.
- `std::fs::canonicalize` returns `\\?\C:\...` paths. Use them to compare paths,
  and strip the `\\?\` before you pass one to git, which can't use them.
- A remote or a path can start with a drive letter, `C:\`, so a colon doesn't
  mean `host:path`.
- Files checked out on Windows, and the output of Windows tools, can end lines
  with CRLF. Rust's `regex` doesn't match `$` before `\r`, so turn `\r\n` into
  `\n` before you match.
- File names can't contain `"`, `*`, `?`, `<`, `>`, `|` or `:`. Leave such a file
  out of a test on Windows with `cfg!(windows)`.
- Tests that run shell commands only work on Unix. Put `#[cfg(unix)]` on them,
  or on the whole test module when every test in it needs a shell, so that
  `use super::*;` isn't left unused.

CI runs `cargo test --no-fail-fast`, so one run shows every failing test, not
just those in the first test binary that fails.

## Before you open a pull request

Run what CI runs. Each must pass with no warnings:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --no-default-features --features tui -- -D warnings
cargo clippy --all-targets --no-default-features --features gui -- -D warnings
cargo test
```

The code is formatted with `rustfmt` and linted with `clippy`, both with their
default settings. `cargo fmt` fixes formatting. Clippy runs once per feature set,
because code behind `#[cfg(feature = ...)]` is only linted when that feature is
on. If a clippy lint is wrong for a specific piece of code, silence it there with
`#[allow(clippy::...)]` and a comment saying why.

CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) runs these on Linux,
and runs clippy and the tests on macOS and Windows too.

Also:

- UI changes need a picture. For the window, use the [scripted
  screenshots](#scripted-screenshots). For the terminal, add a screenshot or a
  short recording.
- Keep the docs in step. A change to a flag, key, config option, command,
  language pack or the feedback message also updates the matching page in
  `site/src/content/docs/`, and the `--help` text in `src/main.rs` or the command's own file.

## Commits and pull requests

- Keep each pull request to one concern. A fix and an unrelated refactor are two
  pull requests.
- Write commit summaries in the imperative, like the existing history: "Add
  full-file view", "Share review logic between interfaces".
- In the description, say what changed and why, and how you tested it.

Code written with an AI agent is fine, as long as you've reviewed it yourself.

## GitHub Actions

The actions the workflows use are pinned to exact commits in
`.github/workflows/actions.lock`. CI checks the lockfile with
`gh actions-lock --verify`, and `cargo test` checks that every `uses:` line has an
entry. Dependabot updates the actions and the lockfile together. If you add or
change a `uses:` line yourself, regenerate the lockfile with the
[`gh actions-lock`](https://github.com/github/gh-actions-lock) extension:

```sh
gh extension install github/gh-actions-lock
gh actions-lock
```

The commit that first ran `rustfmt` over everything is listed in
`.git-blame-ignore-revs`. GitHub's blame view skips it. To skip it in a local
`git blame` too, run once:

```sh
git config blame.ignoreRevsFile .git-blame-ignore-revs
```

## Docs and site

The website is an [Astro](https://astro.build) app in `site/`. The landing page
is `site/src/pages/index.astro`, and the documentation is a
[Starlight](https://starlight.astro.build) section under `/docs/`. Each doc page
is a Markdown file in `site/src/content/docs/`, with its title in the
frontmatter. Each page also sets `slug: docs/<file name>` (`slug: docs` for
`index.md`), which puts it under `/docs/` so the landing page can keep the site
root. The sidebar is listed in `site/astro.config.mjs`. Doc pages link
to each other by file name (`[Keys](keys.md#deciding)`), the way they
read on GitHub, and the build turns those links into site URLs. Images go in
`site/src/content/docs/images/`.

You need Node.js 22.23 or later and pnpm. To preview the site with live reload:

```sh
cd site
pnpm install
pnpm dev                 # http://localhost:4321/
```

`pnpm build` writes the static site to `site/dist/` and fails on a broken
internal link or anchor. Vercel builds and publishes the site from `site/`.

## Releasing

[cargo-dist](https://opensource.axo.dev/cargo-dist/) builds the releases. Its
settings are in [`dist-workspace.toml`](dist-workspace.toml), and it generates
[`.github/workflows/release.yml`](.github/workflows/release.yml) from them. Don't
edit `release.yml` by hand: change `dist-workspace.toml` or the files it points
to, then run `dist generate` and `gh actions-lock`.

For maintainers, to release `0.8.0`:

1. Set `version = "0.8.0"` in `Cargo.toml`, run `cargo check` so `Cargo.lock`
   follows, and commit both to `main`.
2. Tag that commit and push the tag:

   ```sh
   git tag v0.8.0
   git push origin v0.8.0
   ```

3. When the workflow finishes, edit the GitHub release it created and add the
   release notes above the install instructions dist writes.

The workflow stops if the tag doesn't match the version in `Cargo.toml`. It
builds `approbo` for Linux (x86_64, aarch64), macOS (Apple silicon, Intel) and
Windows (x86_64), and creates the release with:

- a `.tar.gz` for each platform (a `.zip` on Windows) and its SHA-256 checksum,
  each archive holding `THIRD-PARTY-LICENSES` (written by
  [`scripts/third-party-licenses.sh`](scripts/third-party-licenses.sh))
- `approbo-installer.sh` and `approbo-installer.ps1`, the `curl | sh` and
  PowerShell installers
- `approbo.rb`, the Homebrew formula, which it also commits to
  [`ZamboniL/homebrew-tap`](https://github.com/ZamboniL/homebrew-tap)

Then it publishes the crate to crates.io
([`publish-crates.yml`](.github/workflows/publish-crates.yml)). A tag with a
prerelease suffix (`v0.8.0-rc.1`) is marked as a prerelease and skips Homebrew
and crates.io.

The release needs two things set up once:

- **crates.io** uses
  [Trusted Publishing](https://crates.io/docs/trusted-publishing), so no token
  is stored in the repository. In the crate's Settings on crates.io, under
  Trusted Publishing, add the repository owner `ZamboniL`, the repository
  `approbo` and the workflow file `release.yml`. If a release fails there after
  the GitHub assets are up, rerun the failed job; a version that already reached
  crates.io is skipped.
- **Homebrew** needs the `ZamboniL/homebrew-tap` repository and a
  `HOMEBREW_TAP_TOKEN` secret in this repository: a fine-grained token with
  read and write access to the tap's contents.

## Licenses of dependencies

The `deny` job in CI runs [cargo-deny](https://embarkstudios.github.io/cargo-deny/)
with [`deny.toml`](deny.toml). It fails when:

- a RustSec advisory covers a crate in `Cargo.lock`. Update the crate; if
  there's no fix, add the advisory to `ignore` in `deny.toml` with a reason.
- a dependency's license isn't in the `allow` list. Check that it's compatible
  with GPL-3.0-or-later before adding it there and to `accepted` in
  [`about.toml`](about.toml).

The same job runs `scripts/third-party-licenses.sh`, which needs `cargo-about`
and `jq`. Besides the crates, it adds the notices of the fonts, icons, grammars
and themes compiled into the binary. The grammar and theme notices are copied
into [`licenses/`](licenses/) for one giallo version, so after upgrading giallo
the script fails until you refresh them as
[`licenses/README.md`](licenses/README.md) describes. A new bundled font or icon
set needs its notice added to the script.

## License

approbo is licensed under the GNU GPL, version 3 or later. By submitting a
contribution, you agree that it's licensed under the same terms.

# Development tools

## Performance suite

`cargo bench --bench perf` times both interfaces on large diffs, so you can tell
whether a change made approbo faster or slower. It builds the release binary,
runs each review a few times and prints the median of every measurement, with
the fastest and slowest run next to it.

Save a baseline before you change anything, then compare with it afterwards:

```sh
cargo bench --bench perf -- --save main       # before the change
cargo bench --bench perf -- --baseline main   # after it
```

With a baseline, each line shows the change in percent. A line says `SLOWER` or
`faster` when it moved by more than 10% and no run of one overlaps the runs of the
other. A bigger move inside that noise says `~ noise`; run with more `--runs` to
settle it.

| Option | Does |
|---|---|
| `--ui tui\|gui\|all` | which interfaces to run (default `all`) |
| `--fixture synthetic\|approbo\|all` | which diffs to review (default `all`) |
| `--runs N` | how many times to run each review (default 3) |
| `--save NAME` | saves the results as baseline `NAME` |
| `--baseline NAME` | compares with baseline `NAME`, or with a results file given by path |

There are two diffs. `synthetic` is a generated repository: about 170 files in
five languages, a 30,000-line file, a 300 KB minified line, and added, deleted and
renamed files. `approbo` is this repository's own history, the 20 commits up to
`5cebd87`. Its commit is fixed so the diff stays the same on every branch; in a
shallow clone it's skipped. Both are built once under `target/perf/fixtures/`.
The window is skipped when there's no display, and each interface is skipped
when the binary was built without it.

Before the window's runs, the suite runs approbo's GPU probe (`src/gpu.rs`) in
the runs' home directory, so on WSL every run draws the way your windows do, and
prints the renderer it found. Each run starts `approbo --tui` or `approbo --gui` on the diff with
`APPROBO_BENCH=FILE`, in a home directory of its own so your config and themes
don't change the numbers. Bench mode times the start of the review, waits until
highlighting and the risk checks are done, then runs a fixed script
(`SCENARIO` in `src/perf.rs`): 150 notches of the mouse wheel down over the diff
and 150 back up, then the keys 150 × `j`, 150 × PageDown, 80 × `]`, `G` and `g`
10 times each, 6 × `s` and 100 × `a`. The window turns the wheel one notch every
third frame, so its smoothed scroll is still moving in the two frames between;
the terminal draws only after each notch. It writes what it measured to `FILE` and
closes without submitting, so nothing in git or `.git/approbo` changes.

| Measurement | What it is |
|---|---|
| `startup.diff_loaded_ms` | when the diff was read from git, counted from the start of `main` |
| `startup.review_ready_ms` | when the review was built, before the interface opens |
| `startup.first_frame_ms` | when the first frame was on screen |
| `startup.ready_ms` | when highlighting and the risk checks were done |
| `startup.script_done_ms` | when the last key of the script was handled |
| `frame.PHASE.mean`, `.p50`, `.p95`, `.max` | how long the frames of one part of the script took, in ms |
| `frame.ready_redraws.*` | the frames drawn while highlighting came in |
| `frame.PHASE.cpu.*` | the window only: eframe's CPU time for those frames, without waiting on the display |
| `process.wall_ms` | the whole run, from starting the process until it exited |
| `process.peak_rss_mb` | the most memory the process used (Linux only) |
| `info.wheel_scrolled` | how far down the wheel phases scrolled the diff: points in the window, rows in the terminal. If the diff ends before 150 notches, the wheel frames stop scrolling and look cheaper than they are |
| `info.bytes_drawn` | the terminal only: how many bytes of escape sequences the script drew |

The terminal draws into an off-screen 200×50 terminal through the same crossterm
backend as a real one, so a frame's time includes encoding it, but not how fast
your terminal emulator shows it. The window runs with vsync off, one key per
frame (or one wheel notch, or nothing), and a frame's time is the time from the start of one frame to the start
of the next. On Wayland the compositor still paces frames, so the `.cpu` numbers
are the ones to compare there.

The numbers only compare on the same machine under similar load. Results go to
`target/perf/last.json` and baselines to `target/perf/baselines/`. When you change
the key script, bump `SCENARIO_VERSION` in `src/perf.rs`: the suite won't compare
results from different scripts.

### The rendered view's benchmark

The rendered view (`P`) has a benchmark of its own, which draws it headless into
an egui context, with no window, on generated Markdown documents and notebooks
from 30 KB to 1.3 MB:

```sh
cargo test --release --bin approbo rendered_view_bench -- --ignored --nocapture
```

It prints, per document, the stages a frame used to redo (parsing, lining the
two versions up, the word diffs) and whole frames in one column and split: the
first one, how many frames it takes to measure the blocks out of sight, a
settled frame, selecting hunk after hunk, and jumping to the last hunk before
anything is measured. `APPROBO_RENDER_BENCH=big` runs only the documents whose
name contains `big`, and `APPROBO_RENDER_FRAMES=N` sets the frames per
measurement (default 40).

### The image previews' benchmark

The previews under binary hunks, and an SVG's rendered view, have one too:

```sh
cargo test --release --bin approbo preview_bench -- --ignored --nocapture
```

It makes a PNG icon, 12 MP PNG and JPEG photos, two SVGs and, with ffmpeg on
`PATH`, a 120-frame GIF and an MP4. For each it prints what a frame asks of the
file before drawing, what the decoding threads spend (decoding, shrinking,
uploading, the difference picture, a video's frames), how long until the picture
shows and until everything is decoded, and a settled frame in each compare mode.
`APPROBO_PREVIEW_BENCH=gif` runs only the files whose name contains `gif`.

## Scripted screenshots

The window can drive itself and save a screenshot. That gives you a picture of a
UI change without clicking through it, and it gives a coding agent working on
approbo a way to see the window it's changing.

```sh
APPROBO_SCREENSHOT=/tmp/shot.png \
APPROBO_KEYS='A r "Remove the debug println" Escape j' \
  cargo run -- --gui path/to/repo
```

What happens:

1. The window opens on the repository's changes as usual.
2. approbo waits until every file is highlighted, so the picture doesn't show
   half-colored code. After 600 frames it goes on anyway.
3. It presses the keys in `APPROBO_KEYS`, one per frame. They go through the same
   keyboard handling as real key presses.
4. It waits until the diff has stopped scrolling (a key that moves the selection
   scrolls it with an animation), for 300 frames at most, then saves the window
   as a PNG and prints `approbo: screenshot saved to ...` on stderr.
5. It closes without submitting. Nothing is recorded or printed on stdout,
   so you can point it at a repository you care about.

`APPROBO_KEYS` is a space-separated list of steps:

| Step | Does |
|---|---|
| `a`, `j`, `]`, ... | presses that key (see [Keys](site/src/content/docs/keys.md)) |
| `A`, `R`, `C` | one uppercase letter presses it with Shift |
| `Space`, `Escape`, `Enter`, `Tab`, `Down`, ... | presses a named key, as egui names it |
| `"some text"` | types the text into the focused text box |

Text goes wherever the focus is. Rejecting (`r`) or commenting (`c`) focuses the
text box, so put the reason right after it, then `Escape` to leave the box before
the next key. Ctrl isn't available, so a script can't submit. An unknown key name
or an unclosed quote stops approbo before the window opens, with exit status 2.
Leave `APPROBO_KEYS` unset to capture the review as it first opens.

The screenshot mode only exists in the window. It needs a display (X11, Wayland or
WSLg on Linux). The window opens at 1320×880 logical pixels, so with display
scaling, the PNG is larger by the scale factor. For the terminal, use a terminal
recorder, like the one behind `docs/tui-demo.svg`.

### Regenerating the README and docs screenshots

`scripts/screenshots.py` retakes the README's `docs/loop.gif`, the landing
page's `site/src/assets/hero-workbench.png` and the pictures in
`site/src/content/docs/images/` (all but `tui-demo.svg`). Run it from
anywhere, with the `approbo` you want to picture on your `PATH` (for example
after `cargo install --path .`), or point `APPROBO_BIN` at another build. The
GIF also needs `ffmpeg`:

```sh
python3 scripts/screenshots.py              # all of them
python3 scripts/screenshots.py turn split   # just these
```

The names are `loop` (the README's GIF), `hero`, `agent-notes`, `split` and `turn`.

Each picture reviews the same small change to a repository named `ratelimit`,
the example used throughout the docs: a `tracing` dependency, a debug `println`
and a new refill rule, made in an agent's turn. The script plays the turn
through the real `approbo hook` and `approbo note` the way Claude Code runs
them, so the review has its notes, its Turn tab and a test run. For the GIF it
also submits the review through the Stop hook, so the agent's card shows
approbo's real feedback, then plays the agent's fix and shoots the follow-up
review. Each GIF frame is a screenshot of the window or a terminal-like card
drawn with ffmpeg, held for a second or more under a caption. It all happens
in a temporary home directory, so your config doesn't change the pictures, and
nothing is written outside it except the pictures. A change to what the pictures show, such as the keys pressed or the
agent's notes, goes in the script.
