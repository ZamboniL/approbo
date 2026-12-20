// SPDX-License-Identifier: GPL-3.0-or-later
mod agents;
mod base;
mod brief;
mod checks;
mod commands;
mod config;
mod diff;
mod draft;
mod followup;
mod git;
#[cfg(feature = "gui")]
mod git_history;
mod github;
#[cfg(all(feature = "gui", target_os = "linux"))]
mod gpu;
mod highlight;
mod hook_session;
mod ignore;
mod inbox;
mod langs;
mod nav;
mod notes;
mod packs;
mod perf;
mod plugins;
mod preview;
mod rail;
mod review;
mod risk;
mod search;
mod session;
#[cfg(feature = "gui")]
mod settings;
mod status;
mod store;
#[cfg(test)]
mod testutil;
mod tm;
mod turn;
mod ui;
mod update;
mod watch;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueHint};
use clap_complete::CompleteEnv;
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use commands::manual::{self, SessionArg};
use commands::sources::Input;
use commands::{hook, info, notes as notes_cmd};
use std::io::IsTerminal;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const AFTER_HELP: &str = "\
Without --gui, --tui, or --ui: $APPROBO_UI (gui, tui or auto), then `mode` in the
[ui] section of config.toml, then auto: the window when a display is available,
else the terminal.

Config lives in ~/.config/approbo (or $XDG_CONFIG_HOME/approbo; %APPDATA%\\approbo
on Windows). Add TextMate grammars to grammars/, VS Code themes to themes/,
unpacked VS Code extensions to extensions/, and plugins to plugins/.

.approboignore files in a repository, at its root or in any directory below it,
leave files out of every review of it, in .gitignore's syntax.

Documentation: https://approbo.app/docs/";

#[derive(Parser, Debug)]
#[command(
    name = "approbo",
    version,
    about = "Review AI-written changes hunk by hunk, and send the review to the agent",
    after_long_help = AFTER_HELP
)]
struct Cli {
    #[command(flatten)]
    ui: UiArgs,

    /// Follow the diff while the review is open (Ctrl+R reloads by hand)
    #[arg(short = 'w', long)]
    watch: bool,

    /// Show notes from FILE over their hunks (`-` reads stdin)
    #[arg(
        long,
        value_name = "FILE",
        allow_hyphen_values = true,
        value_hint = ValueHint::FilePath
    )]
    agent_context: Option<String>,

    /// Review staged changes (HEAD -> index)
    #[arg(long, visible_alias = "cached")]
    staged: bool,

    /// Commit range (A..B, A.., ..B, A...B) and/or repository path (default: .)
    #[arg(
        value_name = "RANGE|PATH",
        num_args = 0..=2,
        value_hint = ValueHint::AnyPath,
        value_parser = parse_target
    )]
    target: Vec<Target>,

    /// Only review files under these paths
    #[arg(last = true, value_name = "PATH", value_hint = ValueHint::AnyPath)]
    pathspec: Vec<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args, Default, Clone, Debug)]
struct UiArgs {
    /// Review in the native window
    #[arg(long, global = true, conflicts_with_all = ["tui", "ui"])]
    gui: bool,

    /// Review in the terminal
    #[arg(long, global = true, conflicts_with_all = ["gui", "ui"])]
    tui: bool,

    /// Choose the interface (auto, gui, or tui)
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "MODE",
        conflicts_with_all = ["gui", "tui"]
    )]
    ui: Option<ui::Choice>,
}

impl UiArgs {
    fn choice(&self) -> Option<ui::Choice> {
        if self.gui {
            Some(ui::Choice::Gui)
        } else if self.tui {
            Some(ui::Choice::Tui)
        } else {
            self.ui
        }
    }
}

/// Options shared by review subcommands (`show`, `stash`, `pr`, `patch`, `pager`, `difftool`, `jj`).
#[derive(Args, Default, Clone, Debug)]
struct SubReviewArgs {
    /// Show notes from FILE over their hunks (`-` reads stdin)
    #[arg(
        long,
        value_name = "FILE",
        allow_hyphen_values = true,
        value_hint = ValueHint::FilePath
    )]
    agent_context: Option<String>,

    /// Only review files under these paths
    #[arg(last = true, value_name = "PATH", value_hint = ValueHint::AnyPath)]
    pathspec: Vec<String>,
}

impl SubReviewArgs {
    fn into_opts(
        self,
        flag: Option<ui::Choice>,
        input: Input,
        path: Option<PathBuf>,
        base: Option<String>,
        post: bool,
    ) -> manual::Opts {
        manual::Opts {
            staged: false,
            flag,
            sess: SessionArg::Off,
            agent_context: self.agent_context,
            input,
            range: None,
            path,
            pathspec: self.pathspec,
            base,
            watch: false,
            post,
        }
    }
}

/// A positional argument of `approbo [RANGE] [PATH]`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Range(String),
    Path(PathBuf),
}

/// An argument with `..` in it is a range (`A..B`, `A..`, `A...B`), unless it
/// contains a `..` parent-directory component (such as `../other-repo`) or is a
/// path that exists on disk.
fn parse_target(s: &str) -> Result<Target, std::convert::Infallible> {
    let path = Path::new(s);
    let has_parent_dir = path.components().any(|c| c == Component::ParentDir);
    Ok(if s.contains("..") && !has_parent_dir && !path.exists() {
        Target::Range(s.to_owned())
    } else {
        Target::Path(path.to_path_buf())
    })
}

fn parse_stash_ref(s: &str) -> Result<String, std::convert::Infallible> {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
        Ok(format!("stash@{{{s}}}"))
    } else {
        Ok(s.to_owned())
    }
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Review one commit against its parent (default: HEAD)
    Show {
        /// Commit revision (default: HEAD)
        #[arg(value_name = "REV", default_value = "HEAD", add = ArgValueCompleter::new(complete_git_refs))]
        rev: String,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review a stash entry (default: latest)
    Stash {
        /// Stash index or ref (default: 0)
        #[arg(value_name = "N", default_value = "stash@{0}", value_parser = parse_stash_ref)]
        entry: String,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review a GitHub pull request or GitLab merge request
    Pr {
        /// PR/MR number, OWNER/REPO#N, or URL
        #[arg(value_name = "N|OWNER/REPO#N|URL")]
        pr: String,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        /// Override the base branch to diff against
        #[arg(long, value_name = "BRANCH", add = ArgValueCompleter::new(complete_git_refs))]
        base: Option<String>,
        /// Post the review to GitHub on submit with gh
        #[arg(long)]
        post: bool,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review a patch file, or one on stdin
    Patch {
        /// Patch file path, or `-` for stdin
        #[arg(
            value_name = "FILE|-",
            allow_hyphen_values = true,
            value_hint = ValueHint::FilePath
        )]
        file: Option<String>,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review diffs as git's pager (`git config --global core.pager "approbo pager"`)
    Pager {
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review two files as git's difftool
    Difftool {
        /// Left (old) file
        #[arg(value_name = "LEFT", value_hint = ValueHint::FilePath)]
        left: PathBuf,
        /// Right (new) file
        #[arg(value_name = "RIGHT", value_hint = ValueHint::FilePath)]
        right: PathBuf,
        /// Display name for the file
        #[arg(value_name = "NAME")]
        name: Option<String>,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Review a Jujutsu revision (default: @)
    Jj {
        /// Jujutsu revision (default: @)
        #[arg(value_name = "REV")]
        rev: Option<String>,
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    Setup(commands::setup::SetupArgs),
    /// Review a Claude Code session's captured changes, or list sessions
    Session {
        /// Session id (or a unique prefix); omit or pass --list to pick from a list
        #[arg(value_name = "ID", conflicts_with = "list", add = ArgValueCompleter::new(complete_sessions))]
        id: Option<String>,
        /// List captured sessions in an interactive table
        #[arg(short = 'l', long)]
        list: bool,
        #[command(flatten)]
        review: SubReviewArgs,
    },
    /// Open the multi-session inbox to review pending agent turns across repositories
    Inbox {
        /// Print pending sessions as a table instead of opening the UI
        #[arg(short = 'l', long)]
        list: bool,
    },
    /// Claude Code hook entry point (UserPromptSubmit, PreToolUse, PostToolUse, Stop,
    /// SessionEnd), or commit what a hook review asked to have committed
    Hook(commands::hook::HookArgs),
    /// Print the skill that teaches an agent to work with approbo, or its install path
    Skill(commands::setup::SkillArgs),
    /// Explain a change to the reviewer, next to the hunk it's about
    Note(commands::notes::NoteArgs),
    /// List or clear notes from the agent or reviewer
    Notes(commands::notes::NotesArgs),
    /// List what the last review of this session asked for, with each item's id
    Feedback(commands::feedback::FeedbackArgs),
    /// Record what you did about an item of the last review
    Resolve(commands::feedback::ResolveArgs),
    /// Show what the reviewer approved and which hunks still wait for review
    Status(commands::feedback::StatusArgs),
    /// Forget the approvals a manual review saved
    Reset {
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
    },
    /// Create the config directory with an example config.toml
    Init,
    /// List languages (built-in and user) and grammar warnings
    Langs,
    /// List syntax themes (* marks the active one)
    Themes,
    /// List the actions [keys] in config.toml can rebind, and their keys (* marks rebound ones)
    Keys,
    /// Show which language FILE is highlighted as
    Lang {
        /// File path to inspect
        #[arg(value_name = "FILE", value_hint = ValueHint::FilePath)]
        file: PathBuf,
    },
    /// List user plugins, what they add, and any load errors
    Plugins,
    /// Inspect what language packs make of a change, command, or check output
    Pack(commands::pack::PackArgs),
    /// Inspect what an agent pack reads from a hook's input and what it replies
    Agent(commands::agent::AgentArgs),
    /// Check hooks, config, packs, plugins, and external tools
    Doctor(commands::doctor::DoctorArgs),
    /// Allow or revoke checks from a repository's .approbo.toml
    Trust {
        /// Repository path (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        path: Option<PathBuf>,
        /// Revoke trust for this repository's checks
        #[arg(long, conflicts_with = "list")]
        revoke: bool,
        /// List all trusted repositories and their checks
        #[arg(long, conflicts_with_all = ["path", "revoke"])]
        list: bool,
    },
    /// Check for a newer release and install it
    ///
    /// Downloads the prebuilt binary from GitHub Releases and verifies its
    /// checksum. A copy installed with `cargo install approbo` checks crates.io
    /// instead and builds the new version with cargo, with the same features. A
    /// copy installed with Homebrew is left alone: run `brew upgrade approbo`.
    Update(commands::update::UpdateArgs),
    /// Print shell completion script
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Internal: run the TUI in a spawned terminal child
    #[command(name = "__tui", hide = true)]
    TuiChild {
        repo: PathBuf,
        dir: PathBuf,
    },
}

impl Cli {
    fn validate(&self) -> Result<(), clap::Error> {
        let ui_count =
            usize::from(self.ui.gui) + usize::from(self.ui.tui) + usize::from(self.ui.ui.is_some());
        if ui_count > 1 {
            return Err(Cli::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "cannot combine --gui, --tui, and --ui",
            ));
        }
        if self.command.is_none() {
            return self.range_and_path().map(|_| ());
        }
        let bad = if self.staged {
            Some("--staged")
        } else if self.watch {
            Some("--watch")
        } else if self.agent_context.is_some() {
            Some("--agent-context (put it after the subcommand)")
        } else if !self.target.is_empty() {
            Some("RANGE|PATH")
        } else if !self.pathspec.is_empty() {
            Some("-- PATH")
        } else {
            None
        };
        if let Some(flag) = bad {
            return Err(Cli::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                format!("{flag} cannot be used with a subcommand"),
            ));
        }
        let stdin_conflict = match self.command.as_ref() {
            Some(Command::Pager { review }) => review.agent_context.as_deref() == Some("-"),
            Some(Command::Patch { file, review, .. }) => {
                (file.is_none() || file.as_deref() == Some("-"))
                    && review.agent_context.as_deref() == Some("-")
            }
            _ => false,
        };
        if stdin_conflict {
            return Err(Cli::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "--agent-context - cannot be used when reading the diff from stdin",
            ));
        }
        Ok(())
    }

    /// Whether this invocation will open an interactive review and does not
    /// consume stdin for its input, so `offer_in_terminal()` may prompt on stdin.
    fn should_offer_setup_update(&self, stdout_is_terminal: bool) -> bool {
        let context_uses_stdin = |ctx: Option<&str>| ctx == Some("-");
        match self.command.as_ref() {
            None => !context_uses_stdin(self.agent_context.as_deref()),
            Some(Command::Session { id, list, review }) => {
                !list
                    && (id.is_some() || stdout_is_terminal)
                    && !context_uses_stdin(review.agent_context.as_deref())
            }
            Some(Command::Inbox { list }) => !list,
            Some(Command::Patch { file, review, .. }) => {
                file.as_deref().is_some_and(|f| f != "-")
                    && !context_uses_stdin(review.agent_context.as_deref())
            }
            Some(
                Command::Show { review, .. }
                | Command::Stash { review, .. }
                | Command::Pr { review, .. }
                | Command::Difftool { review, .. }
                | Command::Jj { review, .. },
            ) => !context_uses_stdin(review.agent_context.as_deref()),
            _ => false,
        }
    }

    /// The range and the repository path given as `approbo [RANGE] [PATH]`, in
    /// either order: at most one of each, and no range with `--staged`.
    fn range_and_path(&self) -> Result<(Option<String>, Option<PathBuf>), clap::Error> {
        let conflict =
            |msg: &str| Cli::command().error(clap::error::ErrorKind::ArgumentConflict, msg);
        let (mut range, mut path) = (None, None);
        for t in &self.target {
            match t {
                Target::Range(r) if range.is_none() => range = Some(r.clone()),
                Target::Range(_) => return Err(conflict("give one RANGE at most")),
                Target::Path(p) if path.is_none() => path = Some(p.clone()),
                Target::Path(_) => {
                    return Err(conflict(
                        "give one repository PATH at most; to review only some files, put them after --",
                    ));
                }
            }
        }
        if self.staged && range.is_some() {
            return Err(conflict(
                "--staged reviews the index, so it can't be combined with a RANGE",
            ));
        }
        Ok((range, path))
    }
}

fn complete_git_refs(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_str().unwrap_or("");
    let mut refs = Vec::new();
    if "HEAD".starts_with(prefix) {
        refs.push(CompletionCandidate::new("HEAD"));
    }
    if let Ok(out) = std::process::Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ])
        .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if line.starts_with(prefix) {
                refs.push(CompletionCandidate::new(line));
            }
        }
    }
    refs
}

fn complete_sessions(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_str().unwrap_or("");
    hook_session::list()
        .into_iter()
        .filter(|e| e.id.starts_with(prefix) || e.short_id.starts_with(prefix))
        .map(|e| CompletionCandidate::new(e.short_id).help(Some(e.summary.into())))
        .collect()
}

pub(crate) fn complete_agents(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_str().unwrap_or("");
    agents::all()
        .iter()
        .filter(|a| a.name.starts_with(prefix))
        .map(|a| CompletionCandidate::new(&a.name))
        .collect()
}

fn main() -> ExitCode {
    #[cfg(all(feature = "gui", target_os = "linux"))]
    if gpu::run_probe_if_asked() {
        return ExitCode::SUCCESS;
    }
    perf::start();
    CompleteEnv::with_factory(Cli::command).complete();
    wslg_env();
    #[cfg(all(feature = "gui", target_os = "linux"))]
    gpu::apply();
    let cli = Cli::parse();
    if let Err(e) = cli.validate() {
        e.exit();
    }
    dispatch(cli)
}

fn dispatch(cli: Cli) -> ExitCode {
    // `main` has validated them already.
    let cli_targets = cli.range_and_path().unwrap_or_default();
    // An update replaces the binary without running `setup` again: before a
    // review, offer to bring an older setup up to date.
    let opens_review = cli.should_offer_setup_update(std::io::stdout().is_terminal());
    let Cli {
        ui,
        watch,
        agent_context,
        staged,
        target: _,
        pathspec,
        command,
    } = cli;
    let flag = ui.choice();
    let (range, path) = cli_targets;
    let should_notify_update = !matches!(
        command,
        Some(
            Command::Hook(_)
                | Command::Update(_)
                | Command::Completions { .. }
                | Command::Note(_)
                | Command::Notes(_)
                | Command::Feedback(_)
                | Command::Resolve(_)
                | Command::Status(_)
                | Command::Pager { .. }
                | Command::TuiChild { .. }
        )
    );
    if should_notify_update {
        update::maybe_print_cli_notice();
    }
    if opens_review {
        commands::setup::offer_in_terminal();
    }
    match command {
        None => {
            let opts = manual::Opts {
                staged,
                flag,
                sess: SessionArg::Off,
                agent_context,
                input: Input::Default,
                range,
                path,
                pathspec,
                base: None,
                watch,
                post: false,
            };
            run_manual(opts)
        }
        Some(Command::Setup(args)) => commands::setup::setup(args),
        Some(Command::Session { id, list, review }) => {
            let opts = review.into_opts(flag, Input::Default, None, None, false);
            match commands::session::run(id, list, opts) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("approbo: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(Command::Inbox { list }) => match commands::session::run_inbox(list, flag) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("approbo: {e}");
                ExitCode::FAILURE
            }
        },
        Some(Command::Skill(args)) => commands::setup::skill(args),
        Some(Command::Note(args)) => notes_cmd::note(args),
        Some(Command::Notes(args)) => notes_cmd::notes(args),
        Some(Command::Feedback(args)) => commands::feedback::feedback(args),
        Some(Command::Resolve(args)) => commands::feedback::resolve(args),
        Some(Command::Status(args)) => commands::feedback::status(args),
        Some(Command::Pack(args)) => commands::pack::run(args),
        Some(Command::Agent(args)) => commands::agent::run(args),
        Some(Command::Doctor(args)) => commands::doctor::run(args),
        Some(Command::Trust { path, revoke, list }) => info::trust(path.as_deref(), revoke, list),
        Some(Command::Hook(args)) => match (args.commit, args.session, args.message) {
            (true, Some(s), Some(m)) => hook::commit(&s, &m),
            _ => hook::run(args.agent.as_deref(), flag),
        },
        Some(Command::TuiChild { repo, dir }) => ui::tui_child(&repo, &dir),
        Some(Command::Reset { path }) => info::reset(path.as_deref()),
        Some(Command::Init) => info::init(),
        Some(Command::Langs) => info::langs(),
        Some(Command::Themes) => info::themes(),
        Some(Command::Keys) => info::keys(),
        Some(Command::Plugins) => info::plugins(),
        Some(Command::Lang { file }) => info::lang(&file.to_string_lossy()),
        Some(Command::Update(args)) => commands::update::run(args),
        Some(Command::Completions { shell }) => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "approbo", &mut std::io::stdout());
            ExitCode::SUCCESS
        }
        Some(Command::Show { rev, path, review }) => {
            let opts = review.into_opts(flag, Input::Show(rev), path, None, false);
            run_manual(opts)
        }
        Some(Command::Stash {
            entry,
            path,
            review,
        }) => {
            let opts = review.into_opts(flag, Input::Show(entry), path, None, false);
            run_manual(opts)
        }
        Some(Command::Pr {
            pr,
            path,
            base,
            post,
            review,
        }) => {
            let opts = review.into_opts(flag, Input::Pr(pr), path, base, post);
            run_manual(opts)
        }
        Some(Command::Patch { file, path, review }) => {
            let opts = review.into_opts(flag, Input::Patch(file), path, None, false);
            run_manual(opts)
        }
        Some(Command::Pager { review }) => {
            let Some(input) = pager_input() else {
                return ExitCode::SUCCESS;
            };
            // A pager runs in a terminal: review there unless asked otherwise.
            let flag = Some(flag.unwrap_or(ui::Choice::Tui));
            let opts = review.into_opts(flag, input, None, None, false);
            run_manual(opts)
        }
        Some(Command::Difftool {
            left,
            right,
            name,
            path,
            review,
        }) => {
            let opts = review.into_opts(flag, Input::Pair { left, right, name }, path, None, false);
            run_manual(opts)
        }
        Some(Command::Jj { rev, path, review }) => {
            let opts = review.into_opts(flag, Input::Jj(rev), path, None, false);
            run_manual(opts)
        }
    }
}

fn run_manual(opts: manual::Opts) -> ExitCode {
    match manual::run(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("approbo: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `approbo pager`: git's output on stdin. A diff is reviewed; anything else (a log
/// without patches, `git branch`, ...) goes to the usual pager as it comes.
fn pager_input() -> Option<Input> {
    use commands::sources::{PAGER_MAX, PAGER_SNIFF, Paged, page_text, read_pager};
    if std::io::stdin().is_terminal() {
        eprintln!(
            "approbo pager reads a diff on stdin. Set it as git's pager:\n  git config --global core.pager \"approbo pager\""
        );
        return None;
    }
    let mut stdin = std::io::stdin().lock();
    match read_pager(&mut stdin, PAGER_SNIFF, PAGER_MAX) {
        Paged::Diff(text) => Some(Input::Text {
            text,
            label: "git output (pager)".into(),
        }),
        Paged::Text {
            head,
            done,
            too_big,
        } => {
            if too_big {
                eprintln!(
                    "approbo: git's output is over {} MB, more than a review can hold; showing it in your usual pager",
                    PAGER_MAX / (1024 * 1024)
                );
            }
            let _ = page_text(
                &head,
                (!done).then_some(&mut stdin as &mut dyn std::io::Read),
            );
            None
        }
    }
}

fn wslg_env_vars<F>(wslg_exists: bool, has: F) -> Vec<(&'static str, &'static str)>
where
    F: Fn(&str) -> bool,
{
    if !wslg_exists
        || has("SSH_CONNECTION")
        || has("SSH_TTY")
        || has("WAYLAND_DISPLAY")
        || has("DISPLAY")
    {
        return Vec::new();
    }
    let mut vars = vec![("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")];
    if !has("XDG_RUNTIME_DIR") {
        vars.push(("XDG_RUNTIME_DIR", "/mnt/wslg/runtime-dir"));
    }
    vars
}

/// Hook processes may be spawned without the WSLg display variables; fill them in.
fn wslg_env() {
    let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    for (k, v) in wslg_env_vars(Path::new("/mnt/wslg").exists(), has) {
        // SAFETY: called first thing in main, before any other thread exists.
        unsafe {
            std::env::set_var(k, v);
        }
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_review_modes_and_pathspec() {
        let c = Cli::try_parse_from(["approbo", "--watch", "--", "src", "tests"]).unwrap();
        assert!(c.watch);
        assert!(c.target.is_empty());
        assert_eq!(c.pathspec, ["src", "tests"]);

        let c = Cli::try_parse_from(["approbo", "--cached", "repo"]).unwrap();
        assert!(c.staged);
        assert_eq!(c.range_and_path().unwrap(), (None, Some("repo".into())));

        let c = Cli::try_parse_from(["approbo", "HEAD~2..", "."]).unwrap();
        assert_eq!(
            c.range_and_path().unwrap(),
            (Some("HEAD~2..".into()), Some(".".into()))
        );

        let c = Cli::try_parse_from(["approbo", "show", "HEAD~1", "--", "src"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Show {
                ref rev,
                ref review,
                ..
            }) if rev == "HEAD~1" && review.pathspec == ["src"]
        ));

        let c = Cli::try_parse_from(["approbo", "show"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Show { ref rev, .. }) if rev == "HEAD"
        ));

        let c = Cli::try_parse_from(["approbo", "stash", "2"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Stash { ref entry, .. }) if entry == "stash@{2}"
        ));

        let c = Cli::try_parse_from(["approbo", "pr", "42", "--base=main", "--post"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Pr {
                ref pr,
                base: Some(ref b),
                post: true,
                ..
            }) if pr == "42" && b == "main"
        ));

        assert!(Cli::try_parse_from(["approbo", "--base", "main"]).is_err());
    }

    #[test]
    fn sorts_ranges_from_paths_in_either_order() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("approbo").chain(args.iter().copied()))
                .unwrap()
                .range_and_path()
        };
        assert_eq!(
            parse(&[".", "main..HEAD"]).unwrap(),
            (Some("main..HEAD".into()), Some(".".into()))
        );
        assert_eq!(parse(&["A...B"]).unwrap(), (Some("A...B".into()), None));
        // `..` alone is the parent directory, which exists: a path.
        assert_eq!(parse(&[".."]).unwrap(), (None, Some("..".into())));
        assert_eq!(parse(&[]).unwrap(), (None, None));

        let err = |args: &[&str]| parse(args).unwrap_err().to_string();
        assert!(err(&["a..b", "c..d"]).contains("one RANGE"));
        assert!(err(&["src", "tests"]).contains("put them after --"));
        let staged = Cli::try_parse_from(["approbo", "--staged", "HEAD~1.."]).unwrap();
        assert!(
            staged
                .validate()
                .unwrap_err()
                .to_string()
                .contains("--staged")
        );
    }

    #[test]
    fn rejects_invalid_flag_combinations() {
        // Global UI conflicts hold across top-level and subcommand positions.
        assert!(
            Cli::try_parse_from(["approbo", "--gui", "show", "--tui"])
                .unwrap()
                .validate()
                .is_err()
        );
        assert!(Cli::try_parse_from(["approbo", "--gui", "--ui=tui"]).is_err());
        let c = Cli::try_parse_from(["approbo", "show", "--ui", "auto"]).unwrap();
        assert_eq!(c.ui.choice(), Some(ui::Choice::Auto));

        // Worktree-only flags don't combine with subcommands or --staged.
        assert!(
            Cli::try_parse_from(["approbo", "--staged", "show"])
                .unwrap()
                .validate()
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["approbo", "--watch", "show"])
                .unwrap()
                .validate()
                .is_err()
        );
        assert!(Cli::try_parse_from(["approbo", "show", "--watch"]).is_err());
        assert!(Cli::try_parse_from(["approbo", "session", "--list", "abc"]).is_err());
        assert!(Cli::try_parse_from(["approbo", "session", "abc"]).is_ok());
        assert!(Cli::try_parse_from(["approbo", "session", "--list"]).is_ok());
        assert!(Cli::try_parse_from(["approbo", "a", "b", "c"]).is_err());

        // Note / notes / setup conflicts.
        assert!(Cli::try_parse_from(["approbo", "note", "--stdin", "a.rs", "hi"]).is_err());
        assert!(Cli::try_parse_from(["approbo", "note", "--summary", "--file", "hi"]).is_err());
        assert!(
            Cli::try_parse_from(["approbo", "note", "--hunk", "1", "--old", "a.rs", "hi"]).is_err()
        );
        assert!(Cli::try_parse_from(["approbo", "notes", "--reviewer", "clear"]).is_err());
        assert!(Cli::try_parse_from(["approbo", "setup", "--remove", "--no-skill"]).is_err());
    }

    #[test]
    fn parses_agent_and_pack_subcommands() {
        let c =
            Cli::try_parse_from(["approbo", "pack", "command", "pytest", "-q", "--watch"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Pack(commands::pack::PackArgs {
                cmd: commands::pack::PackCommand::Command { ref command }
            })) if command == &["pytest", "-q", "--watch"]
        ));
        // Batches, for the pack tests: no words reads commands from stdin.
        let c = Cli::try_parse_from(["approbo", "pack", "command"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Pack(commands::pack::PackArgs {
                cmd: commands::pack::PackCommand::Command { ref command }
            })) if command.is_empty()
        ));
        let c = Cli::try_parse_from(["approbo", "pack", "flags", "a", "b"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Pack(commands::pack::PackArgs {
                cmd: commands::pack::PackCommand::Flags { ref paths }
            })) if paths.len() == 2
        ));
        let c = Cli::try_parse_from(["approbo", "pack", "output", "-z"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Pack(commands::pack::PackArgs {
                cmd: commands::pack::PackCommand::Output { null: true }
            }))
        ));

        let c = Cli::try_parse_from([
            "approbo",
            "note",
            "src/a.rs:10",
            "why",
            "--rationale",
            "reason",
            "--confidence=low",
        ])
        .unwrap();
        assert!(matches!(c.command, Some(Command::Note(_))));

        let c = Cli::try_parse_from(["approbo", "--gui", "hook"]).unwrap();
        assert!(c.ui.gui);
        assert!(matches!(c.command, Some(Command::Hook(_))));

        let c = Cli::try_parse_from(["approbo", "hook", "--tui"]).unwrap();
        assert!(c.ui.tui);
        assert!(matches!(c.command, Some(Command::Hook(_))));

        let c = Cli::try_parse_from(["approbo", "completions", "bash"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Completions {
                shell: clap_complete::Shell::Bash
            })
        ));

        let c = Cli::try_parse_from(["approbo", "__tui", "/repo", "/dir"]).unwrap();
        assert!(matches!(c.command, Some(Command::TuiChild { .. })));

        let c = Cli::try_parse_from(["approbo", "update"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Update(commands::update::UpdateArgs {
                check: false
            }))
        ));

        let c = Cli::try_parse_from(["approbo", "update", "--check"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Update(commands::update::UpdateArgs {
                check: true
            }))
        ));
    }

    #[test]
    fn rejects_agent_context_stdin_with_stdin_diff_subcommands() {
        for args in [
            &["approbo", "pager", "--agent-context", "-"][..],
            &["approbo", "patch", "--agent-context", "-"][..],
            &["approbo", "patch", "-", "--agent-context", "-"][..],
        ] {
            let err = Cli::try_parse_from(args)
                .unwrap()
                .validate()
                .expect_err(&format!("expected conflict for {args:?}"));
            assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
        }

        // Reading agent context from a file with pager, or from stdin with a
        // patch file, does not contend over stdin.
        for args in [
            &["approbo", "pager", "--agent-context", "notes.json"][..],
            &["approbo", "patch", "fix.patch", "--agent-context", "-"][..],
            &[
                "approbo",
                "patch",
                "fix.patch",
                "--agent-context",
                "notes.json",
            ][..],
        ] {
            assert!(
                Cli::try_parse_from(args).unwrap().validate().is_ok(),
                "expected {args:?} to be valid"
            );
        }
    }

    #[test]
    fn setup_update_offer_skips_listing_and_stdin_commands() {
        let offers = |args: &[&str], stdout_tty: bool| {
            Cli::try_parse_from(args)
                .unwrap()
                .should_offer_setup_update(stdout_tty)
        };

        // Listing commands should not prompt on stdin.
        assert!(!offers(&["approbo", "inbox", "--list"], true));
        assert!(!offers(&["approbo", "inbox", "--list"], false));
        assert!(offers(&["approbo", "inbox"], true));
        assert!(!offers(&["approbo", "session", "--list"], true));
        assert!(!offers(&["approbo", "session", "--list"], false));
        assert!(offers(&["approbo", "session"], true));
        assert!(!offers(&["approbo", "session"], false));
        assert!(offers(&["approbo", "session", "abc"], false));

        // Stdin-reading patch/context commands should not prompt on stdin.
        assert!(!offers(&["approbo", "patch"], true));
        assert!(!offers(&["approbo", "patch", "-"], true));
        assert!(offers(&["approbo", "patch", "fix.patch"], true));
        assert!(!offers(
            &["approbo", "patch", "fix.patch", "--agent-context", "-"],
            true
        ));
        assert!(!offers(&["approbo", "--agent-context", "-"], true));
        assert!(!offers(&["approbo", "show", "--agent-context", "-"], true));
        assert!(!offers(&["approbo", "pager"], true));

        // Normal interactive reviews still offer setup updates.
        assert!(offers(&["approbo"], true));
        assert!(offers(&["approbo", "show"], true));
    }

    #[test]
    fn parse_target_treats_parent_dir_paths_as_paths() {
        for raw in [
            "..",
            "../nonexistent-approbo-path",
            "../../other-repo-nonexistent",
            "foo/../nonexistent-approbo-path",
        ] {
            assert_eq!(
                parse_target(raw).unwrap(),
                Target::Path(PathBuf::from(raw)),
                "expected {raw:?} to parse as Target::Path"
            );
        }

        // Nonexistent ../ path with --staged is a repository path, not a range conflict.
        let staged =
            Cli::try_parse_from(["approbo", "--staged", "../nonexistent-approbo-path"]).unwrap();
        assert!(staged.validate().is_ok());
        assert_eq!(
            staged.range_and_path().unwrap(),
            (None, Some(PathBuf::from("../nonexistent-approbo-path")))
        );

        // Combining a real range with a nonexistent ../ path works cleanly.
        let both =
            Cli::try_parse_from(["approbo", "main..HEAD", "../nonexistent-approbo-path"]).unwrap();
        assert_eq!(
            both.range_and_path().unwrap(),
            (
                Some("main..HEAD".into()),
                Some(PathBuf::from("../nonexistent-approbo-path"))
            )
        );

        // Git ranges (including slash-containing ref names) still parse as ranges.
        for raw in ["A..B", "A..", "..B", "A...B", "origin/main..HEAD"] {
            assert_eq!(
                parse_target(raw).unwrap(),
                Target::Range(raw.to_owned()),
                "expected {raw:?} to parse as Target::Range"
            );
        }
    }

    #[test]
    fn wslg_env_skips_headless_ssh_sessions() {
        assert!(wslg_env_vars(true, |k| k == "SSH_CONNECTION").is_empty());
        assert!(wslg_env_vars(true, |k| k == "SSH_TTY").is_empty());
        assert!(wslg_env_vars(true, |k| k == "DISPLAY").is_empty());
        assert!(wslg_env_vars(true, |k| k == "WAYLAND_DISPLAY").is_empty());
        assert!(wslg_env_vars(false, |_| false).is_empty());

        assert_eq!(
            wslg_env_vars(true, |_| false),
            vec![
                ("DISPLAY", ":0"),
                ("WAYLAND_DISPLAY", "wayland-0"),
                ("XDG_RUNTIME_DIR", "/mnt/wslg/runtime-dir"),
            ]
        );
        assert_eq!(
            wslg_env_vars(true, |k| k == "XDG_RUNTIME_DIR"),
            vec![("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")]
        );
    }
}
