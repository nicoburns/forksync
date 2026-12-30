use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// Thin wrapper around the `git` binary, bound to a working directory.
#[derive(Clone, Debug)]
pub struct Git {
    dir: PathBuf,
    extra_path: Option<PathBuf>,
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            extra_path: None,
        }
    }

    /// Returns a copy of this handle operating on a different directory.
    pub fn at(&self, dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            extra_path: self.extra_path.clone(),
        }
    }

    /// Prepends `dir` to `PATH` for every git invocation (used for a downloaded `git-filter-repo`).
    pub fn with_extra_path(mut self, dir: PathBuf) -> Self {
        self.extra_path = Some(dir);
        self
    }

    pub fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.dir).args(args);
        if let Some(extra) = &self.extra_path {
            let mut paths = vec![extra.clone()];
            if let Some(existing) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            cmd.env("PATH", std::env::join_paths(paths).expect("valid PATH"));
        }
        cmd
    }

    /// Runs git, capturing stdout. Fails with stderr on a non-zero exit.
    pub fn read<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command(args);
        let output = cmd
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("failed to run {cmd:?}"))?;
        if !output.status.success() {
            bail!(
                "{} failed: {}",
                describe(&cmd),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned())
    }

    /// Runs git with inherited stdout/stderr. Fails on a non-zero exit.
    pub fn run<I, S>(&self, args: I) -> Result<()>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        if !self.try_run(args)? {
            bail!("git command failed");
        }
        Ok(())
    }

    /// Runs git with stdout redirected to stderr, returning whether it succeeded.
    pub fn try_run<I, S>(&self, args: I) -> Result<bool>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command(args);
        eprintln!("+ {}", describe(&cmd));
        let status = cmd
            .stdin(Stdio::null())
            .stdout(std::io::stderr())
            .status()
            .with_context(|| format!("failed to run {cmd:?}"))?;
        Ok(status.success())
    }

    /// Runs git, discarding all output, returning whether it succeeded.
    pub fn check<I, S>(&self, args: I) -> Result<bool>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command(args);
        let status = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .with_context(|| format!("failed to run {cmd:?}"))?;
        Ok(status.success())
    }

    pub fn rev_parse(&self, rev: &str) -> Result<String> {
        self.read([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .with_context(|| format!("unknown revision {rev}"))
    }

    pub fn try_rev_parse(&self, rev: &str) -> Result<Option<String>> {
        if self.check([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])? {
            self.rev_parse(rev).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool> {
        self.check(["merge-base", "--is-ancestor", ancestor, descendant])
    }

    pub fn count(&self, range: &str, extra: &[&str]) -> Result<usize> {
        let mut args = vec!["rev-list", "--count"];
        args.extend_from_slice(extra);
        args.push(range);
        Ok(self.read(args)?.parse()?)
    }
}

fn describe(cmd: &Command) -> String {
    let mut out = cmd.get_program().to_string_lossy().into_owned();
    for arg in cmd.get_args() {
        out.push(' ');
        out.push_str(&arg.to_string_lossy());
    }
    out
}
