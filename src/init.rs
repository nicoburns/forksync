use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::config::{CONFIG_FILE, Config, Mode};
use crate::git::Git;

const WORKFLOW: &str = include_str!("../templates/forksync.yml");
const WORKFLOW_PATH: &str = ".github/workflows/forksync.yml";

pub fn init(upstream: &str, branches: &[String], mode: Mode, workflow: bool) -> Result<()> {
    let root = Git::new(".")
        .read(["rev-parse", "--show-toplevel"])
        .context("not inside a git repository")?;
    let root = Path::new(&root);

    let config_path = root.join(CONFIG_FILE);
    if config_path.exists() {
        bail!("{} already exists", config_path.display());
    }
    let config = render_config(upstream, branches, mode)?;
    Config::parse(&config).context("generated config is invalid")?;
    std::fs::write(&config_path, config)?;
    eprintln!("Wrote {}", config_path.display());

    let gitignore = root.join(".gitignore");
    let existing = std::fs::read_to_string(&gitignore).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == "/.forksync") {
        let mut contents = existing;
        if !contents.is_empty() && !contents.ends_with('\n') {
            contents.push('\n');
        }
        contents.push_str("/.forksync\n");
        std::fs::write(&gitignore, contents)?;
        eprintln!("Added /.forksync to {}", gitignore.display());
    }

    if workflow {
        let path = root.join(WORKFLOW_PATH);
        if path.exists() {
            bail!("{} already exists", path.display());
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, WORKFLOW)?;
        eprintln!("Wrote {}", path.display());
    }
    Ok(())
}

fn render_config(upstream: &str, branches: &[String], mode: Mode) -> Result<String> {
    let mut out = String::new();
    writeln!(out, "[upstream]")?;
    writeln!(out, "url = {upstream:?}")?;
    writeln!(
        out,
        "# Only mirror some paths, rewriting history with git filter-repo:"
    )?;
    writeln!(out, "# filter = {{ paths-file = \"upstream.paths\" }}")?;

    let default = ["main=main".to_owned()];
    let branches = if branches.is_empty() {
        &default[..]
    } else {
        branches
    };
    for mapping in branches {
        let (local, upstream) = mapping.split_once('=').with_context(|| {
            format!("invalid branch mapping {mapping:?}, expected LOCAL=UPSTREAM")
        })?;
        writeln!(out)?;
        writeln!(out, "[[branch]]")?;
        writeln!(out, "name = {local:?}")?;
        writeln!(out, "upstream = {upstream:?}")?;
        if mode == Mode::Merge {
            writeln!(out, "mode = \"merge\"")?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_config() {
        let text = render_config(
            "https://github.com/rust-windowing/winit",
            &["main=master".into(), "v0.31.x=v0.31.x".into()],
            Mode::Merge,
        )
        .unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.branches.len(), 2);
        assert_eq!(config.branches[1].mirror(), "upstream-v0.31.x");
        assert_eq!(config.branches[0].mode, Mode::Merge);
    }
}
