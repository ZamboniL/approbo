---
title: "Command line"
slug: docs/cli
---

Run `verdict --help` for a summary of all commands, `verdict <command> --help`
for help on a subcommand, and `verdict --version` (or `-V`) for the installed
version.

## Reviews

### `verdict`

```text
verdict [OPTIONS] [PATH] [-- PATH...]
```

Reviews every uncommitted change you haven't approved yet in the repository
containing `PATH` (defaulting to `.`), including staged changes and new
untracked files. Submitting records your approvals and prints the feedback
message (also saved to `.git/verdict-feedback.md`) without modifying your files
or git. See [Reviews and approvals](how-it-works.md).

A bare `verdict` command always runs a manual git review. To review a recorded
agent session later, use [`verdict session`](#verdict-session).

### `verdict --staged`

```text
verdict --staged [OPTIONS] [PATH] [-- PATH...]
```

Reviews staged changes (`HEAD` to index). `--cached` is an alias. Feedback only.

### `verdict RANGE`

```text
verdict RANGE [OPTIONS] [PATH] [-- PATH...]
```

Reviews a commit range (`A..B`, `A..`, `..B`, or `A...B`). Any argument
containing `..` that isn't an existing path is treated as a range. Cannot be
combined with `--staged`. Feedback only. See
[Commits, ranges and stashes](sources.md).

```sh
verdict main...feature
```

### `verdict show`

```text
verdict show [REV] [OPTIONS] [-- PATH...]
```

Reviews a single commit (default `HEAD`) against its first parent. Feedback
only.

### `verdict stash`

```text
verdict stash [N] [OPTIONS] [-- PATH...]
```

Reviews a stash entry (default `stash@{0}`). Pass a number `N` for `stash@{N}`
or any stash revision. Feedback only.

### `verdict pr`

```text
verdict pr N|#N|OWNER/REPO#N|URL [--base BRANCH] [--post] [OPTIONS]
```

Fetches a GitHub pull request or GitLab merge request with `git fetch` and
reviews it from where it left its base branch. Feedback only. See
[Pull requests](pull-requests.md).

`--base BRANCH`
: Override the auto-detected base branch.

`--post`
: Also publish the review to GitHub using the GitHub CLI (`gh`).

```sh
verdict pr owner/repo#123 --post
```

### `verdict patch`

```text
verdict patch [FILE|-] [OPTIONS]
```

Reviews a unified diff from `FILE`, or from stdin with `-` or no argument.
Works outside a git repository. Feedback only. See
[Patch files](pager.md#patch-files).

```sh
git diff main | verdict patch
```

### `verdict pager`

```text
verdict pager [--gui]
```

Reviews a diff piped from git as its pager (in the terminal by default; pass
`--gui` for the window). Non-diff output passes through to your regular pager.
See [git's pager](pager.md#gits-pager).

```sh
git config --global core.pager "verdict pager"
```

### `verdict difftool`

```text
verdict difftool LEFT RIGHT [NAME]
```

Reviews the difference between two files for `git difftool`. `NAME` defaults to
`RIGHT`'s file name. Feedback only.

### `verdict jj`

```text
verdict jj [REV] [OPTIONS]
```

Reviews `jj diff --git -r REV` (default `@`) in the current Jujutsu workspace.
Feedback only. See [Jujutsu](jujutsu.md).

### `verdict session`

```text
verdict session [ID | --list] [OPTIONS] [-- PATH...]
```

Opens a recorded agent session for review and routes your feedback back to that
session. See [Sessions and turns](sessions.md).

`ID`
: Session ID or unique prefix. Omitting `ID` implies `--list`.

`--list`, `-l`
: Show recorded sessions in an interactive picker (prints a plain table when
  stdout isn't a terminal).

### `verdict inbox`

```text
verdict inbox [--list] [OPTIONS]
```

Opens a multi-session inbox that watches pending agent turns across all git
repositories, lets you switch sessions with `I`, inspect repository history in
the **Git** sidebar tab, and advances to the next pending turn after you
submit. By default (`[ui].inbox = true`), `verdict hook` launches and routes
waiting Stop turns into this single shared inbox window. See
[Multi-session inbox](sessions.md#multi-session-inbox).

`--list`, `-l`
: Print pending sessions as a plain-text table (live hook status, repository,
  agent, pending hunks, high-severity flags, age, and summary).

### Common review options

`--gui`, `--tui`, `--ui MODE`
: Pick the interface (`auto`, `gui`, or `tui`). Without these, verdict checks
  `VERDICT_UI`, then `mode` in [`[ui]`](configuration.md#ui), then defaults to
  `auto`.

`--watch`, `-w`
: Reload the diff automatically as files change. Works with plain `verdict` and
  `--staged`. See [Watch mode](watch.md).

`--agent-context FILE`
: Display agent notes from `FILE` (`-` for stdin) in the
  [notes file format](notes-format.md).

`-- PATH...`
: Limit the review to files under these paths (relative to the current
  directory). Must come last.

## For agents

### `verdict note`

```text
verdict note PATH[:LINE[-END]] SUMMARY [--why TEXT] [--author NAME]
             [--old] [--hunk N] [--confidence low|medium|high]
verdict note --file PATH SUMMARY
verdict note --summary SUMMARY
verdict note --stdin
```

Saves a note for the reviewer (live reviews pick it up within a second). See
[Agent notes](agent-notes.md).

`PATH[:LINE[-END]]`
: File path (relative to the current directory) with an optional line or range
  in the new version. Omit lines for a whole-file note.

`SUMMARY`
: One-line headline (cannot be empty).

`--why TEXT`, `--rationale TEXT`
: Extra reasoning shown under the headline.

`--author NAME`
: Label for the note (defaults to `$VERDICT_AUTHOR`, then the connected agent's
  name, otherwise `Agent`).

`--old`
: Treat the line range as lines in the old version (removed code).

`--hunk N`
: Attach the note to hunk `N`.

`--confidence low|medium|high`
: Signal how confident the agent is.

`--file PATH SUMMARY`
: File-level summary shown under the file heading.

`--summary SUMMARY`
: Overall change summary shown in the Turn overview.

`--stdin`
: Read multiple notes as JSON in the [notes file format](notes-format.md).

```sh
verdict note src/limiter.rs:18 "Temporary: shows the token count" --confidence low
```

### `verdict notes`

```text
verdict notes [--json]
verdict notes clear [PATH...]
verdict notes --reviewer [--json]
```

Lists pending agent notes, clears them (all or for specific paths), or prints
the reviewer's unsubmitted decisions (`--reviewer`).

## Coding agents

### `verdict setup`

```text
verdict setup [--dry-run]
verdict setup --hooks [--agent AGENT] [--project] [--dry-run] [--no-skill]
verdict setup --remove [--agent AGENT] [--project]
```

Interactive setup wizard that configures common options in `config.toml` and
connects verdict to one or more coding agents (`claude`, `antigravity`,
`codex`, plus any plugin agent packs). By default it preselects every installed
agent it finds, adds each agent's hooks and verdict skill, preserves existing
config comments, and backs up modified settings files with `.bak-verdict`. See
[Set up Claude Code](claude-code.md) and
[The built-in packs](agent-packs.md#the-built-in-packs).

`--agent AGENT`
: Choose which [agent pack](agent-packs.md) to set up (default `claude`;
  built-in: `claude`, `antigravity`, `codex`, plus any plugin packs). Implies
  `--hooks`.

`--hooks`
: Skip the preference questions and only install or update hooks and the skill.

`--project`
: Install into this repository's agent folder (`.claude/`, `.codex/`, etc.)
  instead of your user folder.

`--dry-run`
: Print what would be written without modifying any files.

`--no-skill`
: Install hooks without the skill.

`--remove`
: Remove verdict's hooks and commit permission (leaving other hooks and the
  skill intact).

If another settings file in the same repo also has verdict's hooks, `setup`
warns you so hooks don't run twice. After `verdict update`, if a new release
changes the hook setup, verdict offers to update your settings before opening a
review (set `VERDICT_NO_SETUP_CHECK=1` to skip this check).

### `verdict skill`

```text
verdict skill
verdict skill path [--agent AGENT] [--project]
```

Prints the verdict `SKILL.md` text, or the path where `verdict setup` installs
it (`path`).

### `verdict hook`

```text
verdict hook [--agent AGENT]
verdict hook --commit --session SESSION -m MESSAGE
```

Entry point invoked by agent hooks (you don't run it directly). Reads hook JSON
on stdin and always exits 0 so hook errors never block the agent. Does nothing
when `VERDICT_DISABLE` is set.

With `--commit`, commits the files that `SESSION` changed since its last
`verdict hook --commit`, using message `MESSAGE`. Only succeeds once after a
review explicitly asked for a commit with no other feedback pending; exits 1
otherwise.

## Setup and info

### `verdict init`

Creates the config directory with an example `config.toml` and empty
`grammars/`, `themes/`, `extensions/`, and `plugins/` folders. Leaves an
existing `config.toml` untouched.

### `verdict doctor`

```text
verdict doctor [--fix] [PATH]
```

Checks your global `config.toml`, any repository `.verdict.toml` and its trust
status, installed agent hooks, loaded plugins and syntax grammars, external
tools (`git`, `rg`, `gh`), and compiled interfaces. Exits non-zero if any check
fails.

`--fix`
: Migrates a 0.x `config.toml` to `version = 1` and renames legacy `check` to
  `checks`, keeping comments and formatting intact.

### `verdict trust`

```text
verdict trust [PATH]
verdict trust --revoke [PATH]
verdict trust --list
```

Allows `[review].checks` from a repository's `.verdict.toml` to run when
reviews open. Trust is tied to the exact list of commands in `.verdict.toml`;
if the list changes, run `verdict trust` again.

`--revoke`
: Removes trust for the repository at `PATH` (default `.`).

`--list`
: Prints every trusted repository and its allowed checks.

### `verdict langs`

Prints the config directory, every available language and alias (custom ones
marked `[user]`), and any grammar or `[languages]` warnings.

### `verdict themes`

Lists available syntax highlighting themes, marking the active one with `*`.

### `verdict keys`

Lists every action the `[keys]` table can rebind, with its name, the keys it has
now, and what it does. Rebound actions are marked `*`. See
[Changing the keys](keys.md#changing-the-keys).

### `verdict lang`

```text
verdict lang FILE
```

Prints the syntax highlighting language chosen for `FILE` (the file doesn't
have to exist).

### `verdict plugins`

Lists loaded [plugins](plugins.md), their language and agent packs, and any
warnings for plugins that failed to load.

### `verdict pack`

```text
verdict pack flags [PATH...]
verdict pack command [COMMAND...]
verdict pack output [-z]
```

Tests how [language packs](language-packs.md) classify unreviewed changes, a
shell command, or command output on stdin.

Each also takes a batch. `flags` with several repositories starts each line with
the repository's path. `command` with no command classifies each line of stdin.
`output -z` reads outputs that each end with a NUL byte. Both print one result
per line.

### `verdict agent`

```text
verdict agent [--agent AGENT] read
verdict agent [--agent AGENT] reply block|context|relay MESSAGE
verdict agent [--agent AGENT] reply allow EVENT
verdict agent [--agent AGENT] relay COMMAND
verdict agent [--agent AGENT] resume SESSION MESSAGE
verdict agent [--agent AGENT] transcript FILE [--repo DIR] [--from BYTES] [--to BYTES]
```

Tests how an [agent pack](agent-packs.md) parses hook input, formats replies,
relays commands, builds resume commands, and reads transcripts without running
a live hook.

### `verdict reset`

```text
verdict reset [PATH]
```

Clears all saved approvals for plain `verdict` reviews in the repository so the
next `verdict` shows the full `git diff HEAD` again. Doesn't affect hook
sessions.

### `verdict update`

```text
verdict update [--check]
```

Checks GitHub Releases for a newer version, verifies its SHA-256 checksum, and
replaces the binary in place. Pass `--check` to only check without installing.

### `verdict completions`

```text
verdict completions SHELL
```

Prints a static shell completion script for `bash`, `elvish`, `fish`,
`powershell`, or `zsh`.

For dynamic completions (including git branches, tags, session IDs, and agent
pack names), source the dynamic hook in your shell config instead:

```sh
# bash (~/.bashrc)
source <(COMPLETE=bash verdict)

# zsh (~/.zshrc)
source <(COMPLETE=zsh verdict)

# fish (~/.config/fish/config.fish)
COMPLETE=fish verdict | source
```

## Exit status

Exits `0` when a review finishes (submitted or not) or when there is nothing to
review. Exits `1` if verdict can't start (outside a git repo, invalid revision,
bad arguments) or when `verdict hook --commit` refuses to commit.
