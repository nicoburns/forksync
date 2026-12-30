mod config;
mod fork;
mod git;
mod github;
mod init;
mod mirror;
mod sync;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use crate::config::Mode;
use crate::fork::Fork;
use crate::git::Git;
use crate::sync::Outcome;

/// Keep a soft fork in sync with its upstream repository.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Path to the config file [default: <repo root>/forksync.toml]
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write a forksync.toml (and optionally a GitHub workflow) for this repository.
    Init {
        /// Upstream repository URL.
        #[arg(long)]
        upstream: String,
        /// Branch mapping as LOCAL=UPSTREAM (repeatable) [default: main=main].
        #[arg(long = "branch", value_name = "LOCAL=UPSTREAM")]
        branches: Vec<String>,
        /// Sync mode for the branches.
        #[arg(long, value_enum, default_value_t = ModeArg::Rebase)]
        mode: ModeArg,
        /// Release branch name template, e.g. "{date}" (see `forksync publish`).
        #[arg(long)]
        release_branch: Option<String>,
        /// Also write .github/workflows/forksync.yml.
        #[arg(long)]
        workflow: bool,
    },
    /// Update the upstream mirror branches (fetching and filtering upstream).
    Mirror {
        /// Only these branches (repeatable).
        #[arg(short, long = "branch")]
        branches: Vec<String>,
        /// Force-push the mirror branches to the remote.
        #[arg(long)]
        push: bool,
    },
    /// Show how far each branch is from its upstream.
    Status {
        #[arg(short, long = "branch")]
        branches: Vec<String>,
        /// Fetch the downstream remote and update the mirrors first.
        #[arg(long)]
        fetch: bool,
        /// List downstream commits.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Rebase HEAD's downstream commits onto the mirror (or another base).
    Rebase {
        /// Config entry to use [default: current branch].
        #[arg(short, long)]
        branch: Option<String>,
        /// New base [default: the branch's mirror].
        #[arg(long)]
        onto: Option<String>,
        /// Extra arguments for git rebase (e.g. -i).
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Mirror upstream, then rebase/merge each branch into its sync branch.
    Sync {
        #[arg(short, long = "branch")]
        branches: Vec<String>,
        /// Use the existing local mirror branches.
        #[arg(long)]
        no_mirror: bool,
        /// Push mirror and sync branches to the remote.
        #[arg(long)]
        push: bool,
        /// Open or update a PR for each updated branch (requires gh and --push).
        #[arg(long, requires = "push")]
        pr: bool,
        /// Open an issue for each conflicting branch, closing it once it syncs (requires gh).
        #[arg(long)]
        issue: bool,
    },
    /// Point each branch's release branch (named after its upstream base) at the branch.
    Publish {
        #[arg(short, long = "branch")]
        branches: Vec<String>,
        /// Print the push instead of running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Replace a branch with its rebased sync branch (force-pushing with lease).
    Land {
        branch: String,
        /// Revision to land [default: the sync branch].
        #[arg(long)]
        from: Option<String>,
        /// Print the pushes instead of running them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Commit staged changes with the author, date and message of another commit.
    CommitFrom {
        commit: String,
        /// Repository containing the commit [default: this one].
        #[arg(long)]
        lookup_repo: Option<PathBuf>,
        /// Extra arguments for git commit.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ModeArg {
    Rebase,
    Merge,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Cmd::Init {
            upstream,
            branches,
            mode,
            release_branch,
            workflow,
        } => {
            let mode = match mode {
                ModeArg::Rebase => Mode::Rebase,
                ModeArg::Merge => Mode::Merge,
            };
            init::init(
                &upstream,
                &branches,
                mode,
                release_branch.as_deref(),
                workflow,
            )?;
        }
        Cmd::Mirror { branches, push } => {
            let fork = Fork::open(cli.config)?;
            let selected = fork.config.select(&branches)?;
            mirror::mirror(&fork, &selected, push)?;
        }
        Cmd::Status {
            branches,
            fetch,
            verbose,
        } => {
            let fork = Fork::open(cli.config)?;
            let selected = fork.config.select(&branches)?;
            if fetch {
                fork.fetch_remote(&selected.iter().map(|b| b.name.clone()).collect::<Vec<_>>())?;
                mirror::mirror(&fork, &selected, false)?;
            }
            sync::status(&fork, &selected, verbose)?;
        }
        Cmd::Rebase { branch, onto, args } => {
            let fork = Fork::open(cli.config)?;
            let name = match branch {
                Some(name) => name,
                None => fork
                    .git
                    .read(["branch", "--show-current"])
                    .ok()
                    .filter(|b| !b.is_empty())
                    .context("HEAD is detached; pass --branch")?,
            };
            let branch = fork.config.branch(&name)?;
            if !sync::rebase(&fork, branch, onto.as_deref(), &args)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::Sync {
            branches,
            no_mirror,
            push,
            pr,
            issue,
        } => {
            let fork = Fork::open(cli.config)?;
            let selected = fork.config.select(&branches)?;
            fork.fetch_remote(&selected.iter().map(|b| b.name.clone()).collect::<Vec<_>>())?;
            if !no_mirror {
                mirror::mirror(&fork, &selected, push)?;
            }
            let mut reports = Vec::new();
            for branch in &selected {
                reports.push(sync::sync_branch(&fork, branch)?);
            }
            let summary = sync::render_report(&reports);
            print!("{summary}");
            if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(path)?;
                writeln!(file, "{summary}")?;
            }
            for report in &reports {
                if push && let Outcome::Updated { .. } = report.outcome {
                    let sync = report.branch.sync_branch();
                    fork.git.run([
                        "push",
                        "--force",
                        &fork.config.remote,
                        &format!("refs/heads/{sync}:refs/heads/{sync}"),
                    ])?;
                }
                if pr {
                    github::open_pr(&fork, report)?;
                }
                if issue {
                    github::report_issue(&fork, report)?;
                }
            }
            if reports
                .iter()
                .any(|r| matches!(r.outcome, Outcome::Conflict { .. }))
            {
                return Ok(ExitCode::from(2));
            }
        }
        Cmd::Publish { branches, dry_run } => {
            let fork = Fork::open(cli.config)?;
            let selected = fork.config.select(&branches)?;
            sync::publish(&fork, &selected, dry_run)?;
        }
        Cmd::Land {
            branch,
            from,
            dry_run,
        } => {
            let fork = Fork::open(cli.config)?;
            let branch = fork.config.branch(&branch)?;
            sync::land(&fork, branch, from.as_deref(), dry_run)?;
        }
        Cmd::CommitFrom {
            commit,
            lookup_repo,
            args,
        } => {
            let git = Git::new(".");
            let lookup = lookup_repo.map(Git::new).unwrap_or_else(|| git.clone());
            if !sync::commit_from(&git, &lookup, &commit, &args)? {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
