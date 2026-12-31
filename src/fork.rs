use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::config::{CONFIG_FILE, Config};
use crate::git::Git;

/// A downstream repository together with its `forksync.toml`.
pub struct Fork {
    pub git: Git,
    pub root: PathBuf,
    pub config: Config,
}

impl Fork {
    pub fn open(config: Option<PathBuf>) -> Result<Self> {
        let root = PathBuf::from(
            Git::new(".")
                .read(["rev-parse", "--show-toplevel"])
                .context("not inside a git repository")?,
        );
        let config_path = config.unwrap_or_else(|| root.join(CONFIG_FILE));
        let config = Config::load(&config_path)?;
        Ok(Self {
            git: Git::new(&root),
            root,
            config,
        })
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(&self.config.cache_dir)
    }

    pub fn remote_ref(&self, branch: &str) -> String {
        format!("refs/remotes/{}/{branch}", self.config.remote)
    }

    /// Fetches the given branches from the downstream remote into remote-tracking refs.
    /// Branches that do not exist on the remote are skipped.
    pub fn fetch_remote(&self, branches: &[String]) -> Result<()> {
        let remote = &self.config.remote;
        let mut args = vec!["ls-remote".to_owned(), "--heads".into(), remote.clone()];
        args.extend(branches.iter().cloned());
        let listed = self.git.read(&args)?;
        let existing: Vec<&str> = listed
            .lines()
            .filter_map(|line| line.split('\t').nth(1)?.strip_prefix("refs/heads/"))
            .collect();
        let mut args = vec!["fetch".to_owned(), "--no-tags".into(), remote.clone()];
        args.extend(
            branches
                .iter()
                .filter(|b| existing.contains(&b.as_str()))
                .map(|b| format!("+refs/heads/{b}:{}", self.remote_ref(b))),
        );
        if args.len() > 3 {
            self.git.run(&args)?;
        }
        Ok(())
    }

    /// Resolves a branch, preferring the remote-tracking ref over the local branch.
    pub fn resolve_branch(&self, branch: &str) -> Result<Option<String>> {
        if let Some(sha) = self.git.try_rev_parse(&self.remote_ref(branch))? {
            return Ok(Some(sha));
        }
        self.git.try_rev_parse(&format!("refs/heads/{branch}"))
    }
}
