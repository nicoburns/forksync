use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::config::Mode;
use crate::fork::Fork;
use crate::sync::{BranchReport, Outcome, files_list};

fn gh(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("gh")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("failed to run gh (is the GitHub CLI installed?)")?;
    if !output.status.success() {
        bail!(
            "gh {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn conflict_issue_title(report: &BranchReport) -> String {
    format!(
        "forksync: {} conflicts with upstream {}",
        report.branch.name, report.branch.upstream
    )
}

fn find_issue(root: &Path, title: &str) -> Result<Option<String>> {
    let found = gh(
        root,
        &[
            "issue",
            "list",
            "--state",
            "open",
            "--search",
            &format!("\"{title}\" in:title"),
            "--json",
            "number,title",
            "--jq",
            &format!(".[] | select(.title == {title:?}) | .number"),
        ],
    )?;
    Ok(found.lines().next().map(str::to_owned))
}

/// Opens or updates the sync PR for a branch that was updated cleanly.
pub fn open_pr(fork: &Fork, report: &BranchReport) -> Result<()> {
    let Outcome::Updated {
        upstream_commits,
        downstream_commits,
        head,
    } = &report.outcome
    else {
        return Ok(());
    };
    let b = report.branch;
    let sync = b.sync_branch();
    let short = &report.upstream_head[..12];
    let mut body = format!(
        "Syncs `{}` with upstream `{}` at {short}: {upstream_commits} new upstream commits, \
         {downstream_commits} downstream commits.\n\n",
        b.name, b.upstream
    );
    body.push_str(&match b.mode {
        Mode::Rebase => format!(
            "The downstream commits were rebased, so this PR cannot be merged with the GitHub \
             button. Once CI passes, land it with:\n\n```sh\nforksync land {}\n```\n",
            b.name
        ),
        Mode::Merge => "Merge this PR with a merge commit (not squash or rebase) so the \
                        upstream history is kept.\n"
            .to_owned(),
    });
    body.push_str(&format!("\nHead: {head}\n"));

    let existing = gh(
        &fork.root,
        &[
            "pr",
            "list",
            "--state",
            "open",
            "--head",
            &sync,
            "--base",
            &b.name,
            "--json",
            "number",
            "--jq",
            ".[0].number",
        ],
    )?;
    if existing.is_empty() {
        let title = format!("Sync {} with upstream {} ({short})", b.name, b.upstream);
        let url = gh(
            &fork.root,
            &[
                "pr", "create", "--base", &b.name, "--head", &sync, "--title", &title, "--body",
                &body,
            ],
        )?;
        eprintln!("Opened {url}");
    } else {
        let title = format!("Sync {} with upstream {} ({short})", b.name, b.upstream);
        gh(
            &fork.root,
            &["pr", "edit", &existing, "--title", &title, "--body", &body],
        )?;
        eprintln!("Updated PR #{existing}");
    }
    Ok(())
}

/// Opens (or comments on) an issue for a conflicting branch, and closes it once the branch syncs.
pub fn report_issue(fork: &Fork, report: &BranchReport) -> Result<()> {
    let title = conflict_issue_title(report);
    let existing = find_issue(&fork.root, &title)?;
    let b = report.branch;
    match (&report.outcome, existing) {
        (
            Outcome::Conflict {
                commit,
                subject,
                files,
            },
            existing,
        ) => {
            let mut body = format!(
                "Syncing `{}` with upstream `{}` at {} failed",
                b.name, b.upstream, report.upstream_head
            );
            if let (Some(c), Some(s)) = (commit, subject) {
                body.push_str(&format!(" while applying {c} ({s})"));
            }
            body.push_str(&format!(
                ".\n\nConflicting files: {}\n\n",
                files_list(files)
            ));
            body.push_str(&match b.mode {
                Mode::Rebase => format!(
                    "To resolve locally:\n\n```sh\nforksync mirror\ngit switch -C {} {}/{}\nforksync rebase --branch {}\n# fix conflicts, `git rebase --continue`, then push {0} and run `forksync land {}`\n```\n",
                    b.sync_branch(),
                    fork.config.remote,
                    b.name,
                    b.name,
                    b.name
                ),
                Mode::Merge => format!(
                    "To resolve locally:\n\n```sh\nforksync mirror\ngit switch -C {} {}/{}\ngit merge {}\n# fix conflicts, commit, push and open a PR\n```\n",
                    b.sync_branch(),
                    fork.config.remote,
                    b.name,
                    b.mirror()
                ),
            });
            match existing {
                None => {
                    let url = gh(
                        &fork.root,
                        &["issue", "create", "--title", &title, "--body", &body],
                    )?;
                    eprintln!("Opened {url}");
                }
                Some(n) => {
                    gh(&fork.root, &["issue", "comment", &n, "--body", &body])?;
                    eprintln!("Commented on issue #{n}");
                }
            }
        }
        (_, Some(n)) => {
            gh(
                &fork.root,
                &[
                    "issue",
                    "close",
                    &n,
                    "--comment",
                    &format!("`{}` now syncs cleanly with upstream.", b.name),
                ],
            )?;
            eprintln!("Closed issue #{n}");
        }
        (_, None) => {}
    }
    Ok(())
}
