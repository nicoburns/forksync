use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::config::{Branch, Mode};
use crate::fork::Fork;
use crate::git::Git;

/// Finds the last upstream commit that `rev`'s downstream commits are based on.
///
/// With a `marker`, this is the parent of the (oldest) commit whose message contains it, which
/// keeps working when upstream hashes change. Otherwise it is the merge-base with `upstream`.
pub fn old_base(git: &Git, rev: &str, upstream: &str, marker: Option<&str>) -> Result<String> {
    match marker {
        Some(marker) => {
            let out = git.read([
                "log",
                "--format=%H",
                "--fixed-strings",
                &format!("--grep={marker}"),
                rev,
            ])?;
            let first = out
                .lines()
                .last()
                .with_context(|| format!("no commit in {rev} matches base-marker {marker:?}"))?;
            git.rev_parse(&format!("{first}~"))
        }
        None => git.read(["merge-base", rev, upstream]).with_context(|| {
            format!("{rev} shares no history with {upstream}; set base-marker in the config")
        }),
    }
}

#[derive(Debug)]
pub enum Outcome {
    UpToDate,
    Updated {
        upstream_commits: usize,
        downstream_commits: usize,
        head: String,
    },
    Conflict {
        commit: Option<String>,
        subject: Option<String>,
        files: Vec<String>,
    },
}

pub struct BranchReport<'a> {
    pub branch: &'a Branch,
    pub upstream_head: String,
    pub outcome: Outcome,
}

/// Rebases or merges the remote downstream branch onto its local mirror in a temporary worktree,
/// storing a successful result in the local sync branch.
pub fn sync_branch<'a>(fork: &Fork, branch: &'a Branch) -> Result<BranchReport<'a>> {
    let git = &fork.git;
    let downstream = fork
        .resolve_branch(&branch.name)?
        .with_context(|| format!("branch {} does not exist", branch.name))?;
    let mirror = git
        .try_rev_parse(&format!("refs/heads/{}", branch.mirror()))?
        .with_context(|| {
            format!(
                "mirror branch {} missing; run `forksync mirror`",
                branch.mirror()
            )
        })?;

    let report = |outcome| BranchReport {
        branch,
        upstream_head: mirror.clone(),
        outcome,
    };

    if git.is_ancestor(&mirror, &downstream)? {
        return Ok(report(Outcome::UpToDate));
    }
    let upstream_commits = git.count(&format!("{downstream}..{mirror}"), &[])?;

    let worktree = Worktree::create(fork, &branch.name, &downstream)?;
    let wt = &worktree.git;
    let (ok, downstream_commits) = match branch.mode {
        Mode::Rebase => {
            let base = old_base(git, &downstream, &mirror, branch.base_marker.as_deref())?;
            let count = git.count(&format!("{base}..{downstream}"), &["--no-merges"])?;
            (wt.try_run(["rebase", "--onto", &mirror, &base])?, count)
        }
        Mode::Merge => {
            let count = git.count(&format!("{mirror}..{downstream}"), &["--no-merges"])?;
            let message = format!(
                "Merge upstream {} ({})",
                branch.upstream,
                &mirror[..12.min(mirror.len())]
            );
            let ok = wt.try_run(["merge", "--no-ff", "--no-edit", "-m", &message, &mirror])?;
            (ok, count)
        }
    };

    if !ok {
        let commit = wt.try_rev_parse("REBASE_HEAD")?;
        let subject = match &commit {
            Some(c) => Some(wt.read(["log", "-1", "--format=%s", c])?),
            None => None,
        };
        let files = wt
            .read(["diff", "--name-only", "--diff-filter=U"])?
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let abort = match branch.mode {
            Mode::Rebase => "rebase",
            Mode::Merge => "merge",
        };
        let _ = wt.check([abort, "--abort"]);
        if commit.is_none() && files.is_empty() {
            bail!("git {abort} of {} failed without a conflict", branch.name);
        }
        return Ok(report(Outcome::Conflict {
            commit,
            subject,
            files,
        }));
    }

    let head = wt.rev_parse("HEAD")?;
    drop(worktree);
    git.run(["branch", "--force", &branch.sync_branch(), &head])?;
    Ok(report(Outcome::Updated {
        upstream_commits,
        downstream_commits,
        head,
    }))
}

/// A detached worktree under the cache directory, removed on drop.
struct Worktree {
    main: Git,
    path: PathBuf,
    git: Git,
}

impl Worktree {
    fn create(fork: &Fork, name: &str, rev: &str) -> Result<Self> {
        let path = fork
            .cache_dir()
            .join("worktrees")
            .join(name.replace('/', "-"));
        let main = fork.git.clone();
        if path.exists() {
            let _ = main.check(["worktree", "remove", "--force", &path.to_string_lossy()]);
            if path.exists() {
                std::fs::remove_dir_all(&path)?;
            }
        }
        main.run(["worktree", "prune"])?;
        main.run([
            "worktree",
            "add",
            "--quiet",
            "--detach",
            &path.to_string_lossy(),
            rev,
        ])?;
        let git = main.at(&path);
        Ok(Self { main, path, git })
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        let _ = self.main.check([
            "worktree",
            "remove",
            "--force",
            &self.path.to_string_lossy(),
        ]);
    }
}

pub fn render_report(reports: &[BranchReport]) -> String {
    let mut out = String::from("## forksync\n\n");
    for r in reports {
        let b = r.branch;
        let upstream = &r.upstream_head[..12.min(r.upstream_head.len())];
        let _ = write!(
            out,
            "- **{}** ← upstream `{}` (`{upstream}`): ",
            b.name, b.upstream
        );
        let _ = match &r.outcome {
            Outcome::UpToDate => writeln!(out, "up to date"),
            Outcome::Updated {
                upstream_commits,
                downstream_commits,
                ..
            } => writeln!(
                out,
                "{upstream_commits} new upstream commits, {downstream_commits} downstream commits {}, ready in `{}`",
                match b.mode {
                    Mode::Rebase => "rebased",
                    Mode::Merge => "kept",
                },
                b.sync_branch()
            ),
            Outcome::Conflict {
                commit,
                subject,
                files,
            } => {
                let _ = write!(out, "**conflict**");
                if let (Some(c), Some(s)) = (commit, subject) {
                    let _ = write!(out, " applying `{}` {s}", &c[..12.min(c.len())]);
                }
                writeln!(out, " in {}", files_list(files))
            }
        };
    }
    out
}

pub fn files_list(files: &[String]) -> String {
    if files.is_empty() {
        return "(no files reported)".into();
    }
    files
        .iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn status(fork: &Fork, branches: &[&Branch], verbose: bool) -> Result<()> {
    let git = &fork.git;
    for b in branches {
        let Some(downstream) = fork.resolve_branch(&b.name)? else {
            println!("{}: branch does not exist", b.name);
            continue;
        };
        let mirror_name = b.mirror();
        let mirror = match git.try_rev_parse(&format!("refs/heads/{mirror_name}"))? {
            Some(sha) => sha,
            None => match fork.resolve_branch(&mirror_name)? {
                Some(sha) => sha,
                None => {
                    println!(
                        "{}: mirror {mirror_name} missing; run `forksync mirror`",
                        b.name
                    );
                    continue;
                }
            },
        };
        let (base, downstream_commits) = match b.mode {
            Mode::Rebase => {
                let base = old_base(git, &downstream, &mirror, b.base_marker.as_deref())?;
                let n = git.count(&format!("{base}..{downstream}"), &["--no-merges"])?;
                (base, n)
            }
            Mode::Merge => {
                let n = git.count(&format!("{mirror}..{downstream}"), &["--no-merges"])?;
                (mirror.clone(), n)
            }
        };
        let behind = git.count(&format!("{downstream}..{mirror}"), &[])?;
        println!(
            "{} ({:?}) ← {} ({mirror_name}): {downstream_commits} downstream commits, {behind} upstream commits behind",
            b.name, b.mode, b.upstream
        );
        if verbose && downstream_commits > 0 {
            let log = git.read([
                "log",
                "--no-merges",
                "--format=    %h %s",
                &format!("{base}..{downstream}"),
            ])?;
            println!("{log}");
        }
    }
    Ok(())
}

/// Rebases HEAD's downstream commits onto `onto` (default: the mirror), like `start-rebase.sh`.
pub fn rebase(fork: &Fork, branch: &Branch, onto: Option<&str>, extra: &[String]) -> Result<bool> {
    let onto = onto
        .map(str::to_owned)
        .unwrap_or_else(|| format!("refs/heads/{}", branch.mirror()));
    let onto_sha = fork.git.rev_parse(&onto)?;
    let base = old_base(&fork.git, "HEAD", &onto_sha, branch.base_marker.as_deref())?;
    let mut args = vec!["rebase".to_owned(), "--onto".into(), onto, base];
    args.extend(extra.iter().cloned());
    let status = fork
        .git
        .command(&args)
        .status()
        .context("failed to run git rebase")?;
    Ok(status.success())
}

/// Force-pushes a rebased sync branch over the downstream branch.
pub fn land(fork: &Fork, branch: &Branch, from: Option<&str>, dry_run: bool) -> Result<()> {
    let git = &fork.git;
    fork.fetch_remote(&[branch.name.clone(), branch.sync_branch()])?;
    let current = git.rev_parse(&fork.remote_ref(&branch.name))?;
    let new = match from {
        Some(rev) => git.rev_parse(rev)?,
        None => fork
            .resolve_branch(&branch.sync_branch())?
            .with_context(|| format!("sync branch {} does not exist", branch.sync_branch()))?,
    };
    if current == new {
        eprintln!("{} is already at {new}", branch.name);
        return Ok(());
    }
    if let Some(mirror) = fork.resolve_branch(&branch.mirror())?
        && !git.is_ancestor(&mirror, &new)?
    {
        eprintln!("warning: {new} does not contain the current mirror {mirror}");
    }
    let mut args = vec!["push".to_owned()];
    if !git.is_ancestor(&current, &new)? {
        args.push(format!(
            "--force-with-lease=refs/heads/{}:{current}",
            branch.name
        ));
    }
    args.push(fork.config.remote.clone());
    args.push(format!("{new}:refs/heads/{}", branch.name));
    if dry_run {
        println!("git {}", args.join(" "));
        Ok(())
    } else {
        git.run(&args)
    }
}

/// Points each branch's release branch (named after its upstream base) at the branch, like
/// stylo's dated branches. Returns the release branch names.
pub fn publish(fork: &Fork, branches: &[&Branch], dry_run: bool) -> Result<()> {
    let git = &fork.git;
    let branches: Vec<_> = branches
        .iter()
        .filter(|b| b.release_branch.is_some())
        .collect();
    if branches.is_empty() {
        eprintln!("no selected branch has a release-branch configured");
        return Ok(());
    }
    let mut refs = Vec::new();
    for b in &branches {
        refs.push(b.name.clone());
        if b.base_marker.is_none() {
            refs.push(b.mirror());
        }
    }
    fork.fetch_remote(&refs)?;

    let mut args = vec![
        "push".to_owned(),
        "--force".into(),
        fork.config.remote.clone(),
    ];
    for b in branches {
        let head = fork
            .resolve_branch(&b.name)?
            .with_context(|| format!("branch {} does not exist", b.name))?;
        let mirror = match &b.base_marker {
            Some(_) => String::new(),
            None => fork
                .resolve_branch(&b.mirror())?
                .with_context(|| format!("mirror {} missing; run `forksync mirror`", b.mirror()))?,
        };
        let base = old_base(git, &head, &mirror, b.base_marker.as_deref())?;
        let name = release_branch_name(git, b.release_branch.as_deref().unwrap(), &base)?;
        eprintln!("{} ({}) → {name}", b.name, &head[..12]);
        args.push(format!("{head}:refs/heads/{name}"));
    }
    if dry_run {
        println!("git {}", args.join(" "));
        Ok(())
    } else {
        git.run(&args)
    }
}

fn release_branch_name(git: &Git, template: &str, base: &str) -> Result<String> {
    let date = git.read(["log", "-1", "--format=%as", base])?;
    let sha = git.read(["rev-parse", "--short=12", base])?;
    Ok(template.replace("{date}", &date).replace("{sha}", &sha))
}

/// Commits staged changes using the authorship of another commit (`commit-from-merge.sh` /
/// `commit-from-squashed.sh`). For merge commits the author comes from the merged branch.
pub fn commit_from(git: &Git, lookup: &Git, commit: &str, extra: &[String]) -> Result<bool> {
    let parents = lookup.read(["rev-list", "--parents", "-n1", commit])?;
    let is_merge = parents.split_whitespace().count() > 2;
    let author_rev = if is_merge {
        format!("{commit}^2")
    } else {
        commit.to_owned()
    };
    let author = lookup.read(["log", "-1", "--format=%aN <%aE>", &author_rev])?;
    let date = lookup.read(["log", "-1", "--format=%cd", commit])?;
    let mut args = vec![
        "commit".to_owned(),
        format!("--author={author}"),
        format!("--date={date}"),
    ];
    if !is_merge {
        let message = lookup.read(["log", "-1", "--format=%B", commit])?;
        args.push(format!("--message={message}"));
    }
    args.extend(extra.iter().cloned());
    let status = git
        .command(&args)
        .status()
        .context("failed to run git commit")?;
    Ok(status.success())
}
