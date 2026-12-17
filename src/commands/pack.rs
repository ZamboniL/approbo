// SPDX-License-Identifier: GPL-3.0-or-later
//! `verdict pack`: what the language packs make of a change, a command or a check's
//! output, printed plainly instead of shown in a review. For writing and testing
//! packs; `tests/packs.rs` drives the built-in ones through it.

use crate::{config, diff, git, packs, risk, turn};
use clap::{Args, Subcommand, ValueHint};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Options for `verdict pack`.
#[derive(Args, Debug)]
#[command(about = "Inspect what language packs make of a change, command, or check output")]
pub struct PackArgs {
    #[command(subcommand)]
    pub cmd: PackCommand,
}

#[derive(Subcommand, Debug)]
pub enum PackCommand {
    /// Print risk flags raised on unreviewed changes (file<TAB>flag; with several
    /// repositories, path<TAB>file<TAB>flag)
    Flags {
        /// Repository paths (default: .)
        #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
        paths: Vec<PathBuf>,
    },
    /// Classify a shell command as test, lint, build, or other (without one, each
    /// line of stdin, one result per line)
    Command {
        /// Shell command words
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_hint = ValueHint::CommandWithArguments
        )]
        command: Vec<String>,
    },
    /// Classify a check's output on stdin as failed or passed
    Output {
        /// Stdin holds several outputs, each ended by a NUL byte; prints one result
        /// per output
        #[arg(short = 'z', long = "null")]
        null: bool,
    },
}

/// `verdict pack ARGS...`.
pub fn run(args: PackArgs) -> ExitCode {
    match args.cmd {
        PackCommand::Flags { paths } => {
            let several = paths.len() > 1;
            let paths = if paths.is_empty() {
                vec![PathBuf::from(".")]
            } else {
                paths
            };
            // One repository failing doesn't stop the others; the exit code says so.
            let mut code = ExitCode::SUCCESS;
            for path in &paths {
                match flags(path) {
                    Ok(lines) if several => {
                        for l in lines {
                            println!("{}\t{l}", path.display());
                        }
                    }
                    Ok(lines) => {
                        for l in lines {
                            println!("{l}");
                        }
                    }
                    Err(e) => {
                        eprintln!("verdict: {e}");
                        code = ExitCode::FAILURE;
                    }
                }
            }
            code
        }
        PackCommand::Command { command } if command.is_empty() => match stdin() {
            Ok(text) => {
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    println!("{}", name(turn::classify(line)));
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("verdict: {e}");
                ExitCode::FAILURE
            }
        },
        PackCommand::Command { command } => {
            println!("{}", name(turn::classify(&command.join(" "))));
            ExitCode::SUCCESS
        }
        PackCommand::Output { null } => {
            let text = match stdin() {
                Ok(text) => text,
                Err(e) => {
                    eprintln!("verdict: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let outputs: Vec<&str> = if null {
                text.split_terminator('\0').collect()
            } else {
                vec![&text]
            };
            for out in outputs {
                let failed = packs::shows_failure(out);
                println!("{}", if failed { "failed" } else { "passed" });
            }
            ExitCode::SUCCESS
        }
    }
}

fn read_lossy(r: &mut dyn Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    r.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn stdin() -> std::io::Result<String> {
    read_lossy(&mut std::io::stdin())
}

/// `path<TAB>flag` for each flag on the unreviewed changes of the repo holding `path`,
/// analyzed as a review of them would be.
fn flags(path: &Path) -> Result<Vec<String>, String> {
    let repo = git::toplevel(path)
        .ok_or_else(|| format!("{} is not inside a git repository", path.display()))?;
    let files = diff::load(&repo, &git::Source::Worktree, None)?;
    let insight = risk::analyze(Some(&repo), &files, &config::load_for(&repo));
    Ok(files
        .iter()
        .zip(insight)
        .flat_map(|(f, ins)| {
            ins.flags
                .into_iter()
                .map(move |fl| format!("{}\t{}", f.path, name(fl.kind)))
        })
        .collect())
}

/// A kind by its serde name, the word the pack cases use (`escape_hatch`, `other`).
fn name(kind: impl serde::Serialize) -> String {
    match serde_json::to_value(kind) {
        Ok(serde_json::Value::String(s)) => s,
        _ => unreachable!("kinds serialize as strings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_lossy_accepts_non_utf8_bytes_and_preserves_nul_delimiters() {
        let raw = b"error: bad \xff byte\0ok\0";
        let text = read_lossy(&mut &raw[..]).unwrap();
        let parts: Vec<&str> = text.split_terminator('\0').collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].contains('\u{FFFD}'));
        assert_eq!(parts[1], "ok");
    }
}
