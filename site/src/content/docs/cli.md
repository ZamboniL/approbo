---
title: "Command line"
slug: docs/cli
---

Run `approbo --help` for a summary of all commands, `approbo <command> --help`
for help on a subcommand, and `approbo --version` (or `-V`) for the installed
version.

## Reviews

### `approbo`

```text
approbo [OPTIONS] [PATH] [-- PATH...]
```

Reviews every uncommitted change you haven't approved yet in the repository
containing `PATH` (defaulting to `.`), including staged changes and new
untracked files. Submitting records your approvals and prints the feedback
message (also saved to `.git/approbo-feedback.md`) without modifying your files
or git. See [Reviews and approvals](how-it-works.md).

A bare `approbo` command always runs a manual git review. To review a recorded
agent session later, use [`approbo session`](#approbo-session).

### `approbo --staged`

```text
approbo --staged [OPTIONS] [PATH] [-- PATH...]
```

Reviews staged changes (`HEAD` to index). `--cached` is an alias. Feedback only.

### `approbo RANGE`

```text
approbo RANGE [OPTIONS] [PATH] [-- PATH...]
```

Reviews a commit range (`A..B`, `A..`, `..B`, or `A...B`). Any argument
containing `..` that isn't an existing path is treated as a range. Cannot be
combined with `--staged`. Feedback only. See
[Commits, ranges and stashes](sources.md).

```sh
approbo main...feature
```

### `approbo show`

```text
approbo show [REV] [OPTIONS] [-- PATH...]
```

Reviews a single commit (default `HEAD`) against its first parent. Feedback
only.

### `approbo stash`

```text
approbo stash [N] [OPTIONS] [-- PATH...]
```

Reviews a stash entry (default `stash@{0}`). Pass a number `N` for `stash@{N}`
or any stash revision. Feedback only.

### `approbo pr`

```text
approbo pr N|#N|OWNER/REPO#N|URL [--base BRANCH] [--post] [OPTIONS]
```

Fetches a GitHub pull request or GitLab merge request with `git fetch` and
reviews it from where it left its base branch. Feedback only. See
[Pull requests](pull-requests.md).

`--base BRANCH`
: Override the auto-detected base branch.

`--post`
: Also publish the review to GitHub using the GitHub CLI (`gh`).

```sh
approbo pr owner/repo#123 --post
```

### `approbo patch`

```text
approbo patch [FILE|-] [OPTIONS]
```

Reviews a unified diff from `FILE`, or from stdin with `-` or no argument.
Works outside a git repository. Feedback only. See
[Patch files](pager.md#patch-files).

```sh
git diff main | approbo patch
```

### `approbo pager`

```text
approbo pager [--gui]
```

Reviews a diff piped from git as its pager (in the terminal by default; pass
`--gui` for the window). Non-diff output passes through to your regular pager.
See [git's pager](pager.md#gits-pager).

```sh
git config --global core.pager "approbo pager"
```

### `approbo difftool`

```text
approbo difftool LEFT RIGHT [NAME]
```

Reviews the difference between two files for `git difftool`. `NAME` defaults to
`RIGHT`'s file name. Feedback only.

### `approbo jj`

```text
approbo jj [REV] [OPTIONS]
```

Reviews `jj diff --git -r REV` (default `@`) in the current Jujutsu workspace.
Feedback only. See [Jujutsu](jujutsu.md).

### `approbo session`

```text
approbo session [ID | --list] [OPTIONS] [-- PATH...]
```

Opens a recorded agent session for review and routes your feedback back to that
session. See [Sessions and turns](sessions.md).

`ID`
: Session ID or unique prefix. Omitting `ID` implies `--list`.

`--list`, `-l`
: Show recorded sessions in an interactive picker (prints a plain table when
  stdout isn't a terminal).

### `approbo inbox`

```text
approbo inbox [--list] [OPTIONS]
```

Opens a multi-session inbox that watches pending agent turns across all git
repositories, lets you switch sessions, inspect repository history in
the **Git** sidebar tab, and advances to the next pending turn after you
submit. By default (`[ui].inbox = true`), `approbo hook` launches and routes
waiting Stop turns into this single shared inbox window. See
[Multi-session inbox](sessions.md#multi-session-inbox).

`--list`, `-l`
: Print pending sessions as a plain-text table (live hook status, repository,
  agent, pending hunks, high-severity flags, age, and summary).

### Common review options

`--gui`, `--tui`, `--ui MODE`
: Pick the interface (`auto`, `gui`, or `tui`). Without these, approbo checks
  `APPROBO_UI`, then `mode` in [`[ui]`](configuration.md#ui), then defaults to
  `auto`.

`--watch`, `-w`
: Reload the diff automatically as files change. Works with plain `approbo` and
  `--staged`. See [Watch mode](watch.md).

`--agent-context FILE`
: Display agent notes from `FILE` (`-` for stdin) in the
  [notes file format](notes-format.md).

`-- PATH...`
: Limit the review to files under these paths (relative to the current
  directory). Must come last.

## For agents

### `approbo note`

```text
approbo note PATH[:LINE[-END]] SUMMARY [--why TEXT] [--author NAME]
             [--old] [--hunk N] [--confidence low|medium|high]
approbo note --file PATH SUMMARY
approbo note --summary SUMMARY
approbo note --stdin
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
: Label for the note (defaults to `$APPROBO_AUTHOR`, then the connected agent's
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
approbo note src/limiter.rs:18 "Temporary: shows the token count" --confidence low
```

### `approbo notes`

```text
approbo notes [--json]
approbo notes clear [PATH...]
approbo notes --reviewer [--json]
```

Lists pending agent notes, clears them (all or for specific paths), or prints
the reviewer's unsubmitted decisions (`--reviewer`).

### `approbo feedback`

```text
approbo feedback [--json] [--session ID]
```

Lists what the last review of the session asked for: each item's id (`F3`),
whether the agent has resolved it, where it is, and the reviewer's words. The
session is the agent session the command runs in (or
[`APPROBO_SESSION`](environment.md#approbo_session)); pass `--session` (an id or
a unique prefix) outside one.

### `approbo resolve`

```text
approbo resolve ID (--fixed TEXT | --answered TEXT | --declined TEXT)
                [--at PATH[:LINE]] [--session ID]
```

Records what the agent did about item `ID` of the last review, shown under the
item in the next review. See
[Recording what the agent did](feedback.md#recording-what-the-agent-did).

`--fixed TEXT`
: The agent changed the code as asked: what it changed.

`--answered TEXT`
: The agent answered the question: the answer.

`--declined TEXT`
: The agent didn't do it: why not.

`--at PATH[:LINE]`
: Where the fix is, when it isn't where the item was (path relative to the
  current directory, line in the new version).

Resolving an item again replaces the earlier reply.

```sh
approbo resolve F3 --fixed "Switched to tracing::debug!" --at src/limiter.rs:18
```

### `approbo status`

```text
approbo status [--json] [--session ID]
```

Shows the agent where the session's review stands: every hunk you haven't
approved yet (its number and lines), with the items of your last review that land
on it, by id and whether the agent resolved them; the files you approved in full
since approbo last committed for the session; and items about files the agent
hasn't changed since. A review that's open but not submitted isn't reflected.

```text
Waiting for review: 1 hunk in 1 file.

src/limiter.rs (modified, changed this turn)
  hunk 2 (18)            F2 reject, fixed

Approved, not committed yet:
  Cargo.toml
```

`--json` prints the same as JSON. The session is found as for
[`approbo feedback`](#approbo-feedback).

## Coding agents

### `approbo setup`

```text
approbo setup [--dry-run]
approbo setup --hooks [--agent AGENT] [--project] [--dry-run] [--no-skill]
              [--allow-commands]
approbo setup --remove [--agent AGENT] [--project]
```

Interactive setup wizard that configures common options in `config.toml` and
connects approbo to one or more coding agents (`claude`, `antigravity`,
`codex`, plus any plugin agent packs). By default it preselects every installed
agent it finds, adds each agent's hooks and approbo skill, preserves existing
config comments, and backs up modified settings files with `.bak-approbo`. See
[Connect your agent](agents.md) and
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

`--allow-commands`
: Also let the agent run approbo's own commands (`approbo note`, `notes`,
  `feedback`, `resolve` and `status`), and the commit a review asks for
  (`approbo hook --commit`), without asking you each time, for agents with a
  permission list (Claude Code). Off unless you ask for it; the wizard
  asks too, and defaults to no. Running setup again without it keeps rules it
  added earlier. See [Commands the agent runs](agents.md#commands-the-agent-runs).

`--remove`
: Remove approbo's hooks and the `--allow-commands` permission rules (leaving
  other hooks and the skill intact).

If another settings file in the same repo also has approbo's hooks, `setup`
warns you so hooks don't run twice. After `approbo update`, if a new release
changes the hook setup, approbo offers to update your settings before opening a
review (set `APPROBO_NO_SETUP_CHECK=1` to skip this check).

### `approbo skill`

```text
approbo skill
approbo skill path [--agent AGENT] [--project]
```

Prints the approbo `SKILL.md` text, or the path where `approbo setup` installs
it (`path`).

### `approbo hook`

```text
approbo hook [--agent AGENT]
approbo hook --commit --session SESSION -m MESSAGE
```

Entry point invoked by agent hooks (you don't run it directly). Reads hook JSON
on stdin and always exits 0 so hook errors never block the agent. Does nothing
when `APPROBO_DISABLE` is set.

With `--commit`, commits the files that `SESSION` changed since its last
`approbo hook --commit`, using message `MESSAGE`. Only succeeds once after a
review explicitly asked for a commit with no other feedback pending; exits 1
otherwise.

## Setup and info

### `approbo init`

Creates the config directory with an example `config.toml` and empty
`grammars/`, `themes/`, `extensions/`, and `plugins/` folders. Leaves an
existing `config.toml` untouched.

### `approbo doctor`

```text
approbo doctor [--fix] [PATH]
```

Checks your global `config.toml`, any repository `.approbo.toml` and its trust
status, installed agent hooks, loaded plugins and syntax grammars, external
tools (`git`, `rg`, `gh`), and compiled interfaces. Exits non-zero if any check
fails.

`--fix`
: Migrates a 0.x `config.toml` to `version = 1` and renames legacy `check` to
  `checks`, keeping comments and formatting intact.

### `approbo trust`

```text
approbo trust [PATH]
approbo trust --revoke [PATH]
approbo trust --list
```

Allows `[review].checks` from a repository's `.approbo.toml` to run when
reviews open. Trust is tied to the exact list of commands in `.approbo.toml`;
if the list changes, run `approbo trust` again.

`--revoke`
: Removes trust for the repository at `PATH` (default `.`).

`--list`
: Prints every trusted repository and its allowed checks.

### `approbo langs`

Prints the config directory, every available language and alias (custom ones
marked `[user]`), and any grammar or `[languages]` warnings.

### `approbo themes`

Lists available syntax highlighting themes, marking the active one with `*`.

### `approbo keys`

Lists every action the `[keys]` table can rebind, with its name, the keys it has
now, and what it does. Rebound actions are marked `*`. See
[Changing the keys](keys.md#changing-the-keys).

### `approbo lang`

```text
approbo lang FILE
```

Prints the syntax highlighting language chosen for `FILE` (the file doesn't
have to exist).

### `approbo plugins`

Lists loaded [plugins](plugins.md), their language and agent packs, and any
warnings for plugins that failed to load.

### `approbo pack`

```text
approbo pack flags [PATH...]
approbo pack command [COMMAND...]
approbo pack output [-z]
```

Tests how [language packs](language-packs.md) classify unreviewed changes, a
shell command, or command output on stdin.

Each also takes a batch. `flags` with several repositories starts each line with
the repository's path. `command` with no command classifies each line of stdin.
`output -z` reads outputs that each end with a NUL byte. Both print one result
per line.

### `approbo agent`

```text
approbo agent [--agent AGENT] read
approbo agent [--agent AGENT] reply block|context|relay MESSAGE
approbo agent [--agent AGENT] reply allow EVENT
approbo agent [--agent AGENT] relay COMMAND
approbo agent [--agent AGENT] resume SESSION MESSAGE
approbo agent [--agent AGENT] transcript FILE [--repo DIR] [--from BYTES] [--to BYTES]
```

Tests how an [agent pack](agent-packs.md) parses hook input, formats replies,
relays commands, builds resume commands, and reads transcripts without running
a live hook.

### `approbo reset`

```text
approbo reset [PATH]
```

Clears all saved approvals for plain `approbo` reviews in the repository so the
next `approbo` shows the full `git diff HEAD` again. Doesn't affect hook
sessions.

### `approbo update`

```text
approbo update [--check]
```

Checks GitHub Releases for a newer version, verifies its SHA-256 checksum, and
replaces the binary in place. If you installed approbo with `cargo install
approbo`, it checks crates.io instead and runs `cargo install` for the new
version with the features you built it with. A copy installed with Homebrew
isn't replaced: it tells you to run `brew upgrade approbo` instead. Pass
`--check` to only check without installing.

### `approbo completions`

```text
approbo completions SHELL
```

Prints a static shell completion script for `bash`, `elvish`, `fish`,
`powershell`, or `zsh`.

For dynamic completions (including git branches, tags, session IDs, and agent
pack names), source the dynamic hook in your shell config instead:

```sh
# bash (~/.bashrc)
source <(COMPLETE=bash approbo)

# zsh (~/.zshrc)
source <(COMPLETE=zsh approbo)

# fish (~/.config/fish/config.fish)
COMPLETE=fish approbo | source
```

## Exit status

Exits `0` when a review finishes (submitted or not) or when there is nothing to
review. Exits `1` if approbo can't start (outside a git repo, invalid revision,
bad arguments) or when `approbo hook --commit` refuses to commit.
