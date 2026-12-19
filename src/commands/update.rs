// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo update`: check for a newer version and install it, from GitHub
//! Releases, or with cargo from crates.io for a copy `cargo install` put in place.

use crate::update::{self, CURRENT_VERSION, CheckOutcome};
use clap::Args;
use std::process::ExitCode;

#[derive(Args, Debug)]
pub struct UpdateArgs {
    /// Only check whether a newer release is available without installing it
    #[arg(long)]
    pub check: bool,
}

pub fn run(args: UpdateArgs) -> ExitCode {
    update::cleanup_old_exe();
    eprintln!(
        "Checking {} for updates (current: v{CURRENT_VERSION})...",
        update::source_name()
    );
    let outcome = match update::check_latest() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("approbo update: {e}");
            return ExitCode::FAILURE;
        }
    };

    let info = match outcome {
        CheckOutcome::UpToDate => {
            println!("approbo v{CURRENT_VERSION} is already up to date.");
            return ExitCode::SUCCESS;
        }
        CheckOutcome::UpdateAvailable(info) => info,
    };

    if args.check {
        println!(
            "Update available: v{CURRENT_VERSION} -> v{} ({})",
            info.version, info.release_url
        );
        println!("Run `approbo update` to install it.");
        return ExitCode::SUCCESS;
    }

    eprintln!(
        "Updating approbo: v{CURRENT_VERSION} -> v{}...",
        info.version
    );
    match update::install_release(&info, |step| eprintln!("  {step}")) {
        Ok(path) => {
            println!("Updated approbo to v{} ({}).", info.version, path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("approbo update: {e}");
            eprintln!("Release page: {}", info.release_url);
            ExitCode::FAILURE
        }
    }
}
