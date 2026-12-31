use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{Branch, Filter};
use crate::fork::Fork;
use crate::git::Git;

/// Updates the local mirror branches from upstream (filtering if configured), optionally
/// force-pushing them to the downstream remote.
pub fn mirror(fork: &Fork, branches: &[&Branch], push: bool) -> Result<()> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for b in branches {
        let pair = (b.upstream.clone(), b.mirror());
        if !pairs.contains(&pair) {
            pairs.push(pair);
        }
    }

    let current = fork
        .git
        .read(["branch", "--show-current"])
        .unwrap_or_default();
    if let Some((_, m)) = pairs.iter().find(|(_, m)| *m == current) {
        bail!("mirror branch {m} is checked out; switch to another branch first");
    }

    let source = match &fork.config.upstream.filter {
        None => fork.config.upstream.url.clone(),
        Some(filter) => filtered_upstream(fork, filter, &pairs)?
            .to_string_lossy()
            .into_owned(),
    };

    eprintln!("Updating mirror branches from {source}");
    let mut args = vec!["fetch".to_owned(), "--no-tags".into(), source];
    args.extend(
        pairs
            .iter()
            .map(|(u, m)| format!("+refs/heads/{u}:refs/heads/{m}")),
    );
    fork.git.run(&args)?;

    if push {
        let mut args = vec![
            "push".to_owned(),
            "--force".into(),
            fork.config.remote.clone(),
        ];
        args.extend(
            pairs
                .iter()
                .map(|(_, m)| format!("refs/heads/{m}:refs/heads/{m}")),
        );
        fork.git.run(&args)?;
    }
    Ok(())
}

/// Fetches upstream into a cached bare repository, then produces a filtered copy of it.
fn filtered_upstream(fork: &Fork, filter: &Filter, pairs: &[(String, String)]) -> Result<PathBuf> {
    let cache_dir = fork.cache_dir();
    std::fs::create_dir_all(&cache_dir)?;
    let cache = cache_dir.join("upstream.git");
    if !cache.exists() {
        fork.git
            .run(["init", "--bare", "--quiet", &cache.to_string_lossy()])?;
    }
    let cache_git = fork.git.at(&cache);
    let mut args = vec![
        "fetch".to_owned(),
        "--no-tags".into(),
        "--progress".into(),
        fork.config.upstream.url.clone(),
    ];
    args.extend(
        pairs
            .iter()
            .map(|(u, _)| format!("+refs/heads/{u}:refs/heads/{u}")),
    );
    cache_git.run(&args)?;

    let filtered = cache_dir.join("filtered.git");
    if filtered.exists() {
        std::fs::remove_dir_all(&filtered)?;
    }
    // Cloning and then filtering in place is much faster than `filter-repo --source --target`.
    fork.git.run([
        "clone",
        "--bare",
        "--quiet",
        &cache.to_string_lossy(),
        &filtered.to_string_lossy(),
    ])?;

    let paths_file = fork.root.join(&filter.paths_file);
    if !paths_file.exists() {
        bail!("filter paths file {} does not exist", paths_file.display());
    }
    let git = filter_repo(fork, &filter.filter_repo_version)?;
    git.at(&filtered).run([
        "filter-repo",
        "--force",
        "--paths-from-file",
        &paths_file.to_string_lossy(),
    ])?;
    Ok(filtered)
}

/// Returns a `Git` that can run `git filter-repo`, downloading it into the cache if needed.
fn filter_repo(fork: &Fork, version: &str) -> Result<Git> {
    if fork.git.check(["filter-repo", "--version"])? {
        return Ok(fork.git.clone());
    }
    let bin = fork.cache_dir().join("bin").join(version);
    let script = bin.join("git-filter-repo");
    if !script.exists() {
        download_filter_repo(version, &bin, &script)?;
    }
    let git = fork.git.clone().with_extra_path(bin);
    if !git.check(["filter-repo", "--version"])? {
        bail!(
            "git-filter-repo {version} was downloaded to {} but does not run (is python3 installed?)",
            script.display()
        );
    }
    Ok(git)
}

fn download_filter_repo(version: &str, bin: &Path, script: &Path) -> Result<()> {
    std::fs::create_dir_all(bin)?;
    let url = format!(
        "https://raw.githubusercontent.com/newren/git-filter-repo/{version}/git-filter-repo"
    );
    eprintln!("Downloading git-filter-repo {version}");
    let status = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--output",
        ])
        .arg(script)
        .arg(&url)
        .status()
        .context("failed to run curl")?;
    if !status.success() {
        let _ = std::fs::remove_file(script);
        bail!("failed to download {url}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}
