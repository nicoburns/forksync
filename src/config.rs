use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const CONFIG_FILE: &str = "forksync.toml";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Config {
    /// Remote that the downstream branches are pushed to.
    #[serde(default = "default_remote")]
    pub remote: String,
    /// Directory (relative to the repository root) for caches and temporary worktrees.
    #[serde(default = "default_cache_dir")]
    pub cache_dir: PathBuf,
    pub upstream: Upstream,
    #[serde(rename = "branch")]
    pub branches: Vec<Branch>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Upstream {
    pub url: String,
    pub filter: Option<Filter>,
}

/// Rewrites upstream history with `git filter-repo` before mirroring it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Filter {
    /// File passed to `git filter-repo --paths-from-file`, relative to the repository root.
    pub paths_file: PathBuf,
    /// Version of `git-filter-repo` to download if it is not installed.
    #[serde(default = "default_filter_repo_version")]
    pub filter_repo_version: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Downstream commits are rebased onto each new upstream.
    #[default]
    Rebase,
    /// Upstream is merged into the downstream branch.
    Merge,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Branch {
    /// Downstream branch.
    pub name: String,
    /// Upstream branch it tracks.
    pub upstream: String,
    /// Downstream branch holding the (filtered) upstream history. Defaults to `upstream-<upstream>`.
    pub mirror: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    /// Commit message of the first downstream commit. Needed when upstream hashes can change
    /// (e.g. after changing a filter); otherwise the merge-base is used.
    pub base_marker: Option<String>,
    /// Branch that receives proposed syncs. Defaults to `forksync/<name>`.
    pub sync_branch: Option<String>,
    /// Name template for a release branch that `forksync publish` keeps pointing at this branch,
    /// one per upstream base (like stylo's dated branches). Supports `{date}` (author date of the
    /// upstream base, YYYY-MM-DD) and `{sha}` (its abbreviated hash).
    pub release_branch: Option<String>,
}

impl Branch {
    pub fn mirror(&self) -> String {
        self.mirror
            .clone()
            .unwrap_or_else(|| format!("upstream-{}", self.upstream))
    }

    pub fn sync_branch(&self) -> String {
        self.sync_branch
            .clone()
            .unwrap_or_else(|| format!("forksync/{}", self.name))
    }
}

fn default_remote() -> String {
    "origin".into()
}

fn default_cache_dir() -> PathBuf {
    ".forksync".into()
}

fn default_filter_repo_version() -> String {
    "v2.47.0".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid config {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Config = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.branches.is_empty() {
            bail!("at least one [[branch]] is required");
        }
        for (i, a) in self.branches.iter().enumerate() {
            for b in &self.branches[i + 1..] {
                if a.name == b.name {
                    bail!("branch {} is configured twice", a.name);
                }
                if a.mirror() == b.mirror() && a.upstream != b.upstream {
                    bail!("branches {} and {} use the same mirror", a.name, b.name);
                }
            }
            if a.mirror() == a.name || a.sync_branch() == a.name {
                bail!(
                    "branch {}: mirror and sync-branch must differ from name",
                    a.name
                );
            }
        }
        Ok(())
    }

    pub fn branch(&self, name: &str) -> Result<&Branch> {
        self.branches
            .iter()
            .find(|b| b.name == name)
            .with_context(|| format!("branch {name} is not configured in {CONFIG_FILE}"))
    }

    /// Selects branches by name, or all branches if `names` is empty.
    pub fn select(&self, names: &[String]) -> Result<Vec<&Branch>> {
        if names.is_empty() {
            return Ok(self.branches.iter().collect());
        }
        names.iter().map(|n| self.branch(n)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let config = Config::parse(
            r#"
            [upstream]
            url = "https://github.com/rust-windowing/winit"

            [[branch]]
            name = "main"
            upstream = "master"
            "#,
        )
        .unwrap();
        assert_eq!(config.remote, "origin");
        let branch = config.branch("main").unwrap();
        assert_eq!(branch.mode, Mode::Rebase);
        assert_eq!(branch.mirror(), "upstream-master");
        assert_eq!(branch.sync_branch(), "forksync/main");
    }

    #[test]
    fn rejects_duplicate_branches() {
        let err = Config::parse(
            r#"
            [upstream]
            url = "x"
            [[branch]]
            name = "main"
            upstream = "master"
            [[branch]]
            name = "main"
            upstream = "other"
            "#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("configured twice"));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(
            Config::parse(
                r#"
                [upstream]
                url = "x"
                [[branch]]
                name = "main"
                upstream = "master"
                mod = "merge"
                "#,
            )
            .is_err()
        );
    }
}
