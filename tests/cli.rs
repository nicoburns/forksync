use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            tmp: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn cmd(&self, program: &str, dir: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(dir)
            .env("HOME", self.tmp.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env_remove("GITHUB_STEP_SUMMARY");
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.cmd("git", dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn forksync(&self, dir: &Path, args: &[&str]) -> Output {
        self.cmd(env!("CARGO_BIN_EXE_forksync"), dir)
            .args(args)
            .output()
            .unwrap()
    }

    fn forksync_ok(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.forksync(dir, args);
        assert!(
            out.status.success(),
            "forksync {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn commit(&self, dir: &Path, file: &str, contents: &str, message: &str) -> String {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
        self.git(dir, &["add", file]);
        self.git(dir, &["commit", "-q", "-m", message]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    /// An upstream repo (`master`), a bare downstream remote, and a downstream clone whose
    /// `main` is upstream plus a commit adding `config`.
    fn setup(&self, config: &str) -> (PathBuf, PathBuf, PathBuf) {
        let upstream = self.path("upstream");
        std::fs::create_dir(&upstream).unwrap();
        self.git(&upstream, &["init", "-q", "-b", "master"]);
        self.commit(&upstream, "a.txt", "one\n", "Upstream 1");
        self.commit(&upstream, "b.txt", "one\n", "Upstream 2");

        let origin = self.path("origin.git");
        self.git(
            self.tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        );

        let work = self.path("work");
        self.git(
            self.tmp.path(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                work.to_str().unwrap(),
            ],
        );
        self.git(
            &work,
            &["remote", "set-url", "origin", origin.to_str().unwrap()],
        );
        self.git(&work, &["switch", "-q", "-c", "main"]);
        let config = config.replace("UPSTREAM", upstream.to_str().unwrap());
        std::fs::write(work.join(".gitignore"), "/.forksync\n").unwrap();
        self.git(&work, &["add", ".gitignore"]);
        self.commit(&work, "forksync.toml", &config, "Downstream initial commit");
        self.git(&work, &["push", "-q", "origin", "main"]);
        (upstream, origin, work)
    }
}

const REBASE_CONFIG: &str = r#"
[upstream]
url = "UPSTREAM"

[[branch]]
name = "main"
upstream = "master"
release-branch = "release-{sha}"
"#;

#[test]
fn rebase_sync_and_land() {
    let env = Env::new();
    let (upstream, origin, work) = env.setup(REBASE_CONFIG);
    env.commit(&work, "c.txt", "downstream\n", "Downstream patch");
    env.git(&work, &["push", "-q", "origin", "main"]);
    let new_upstream = env.commit(&upstream, "a.txt", "two\n", "Upstream 3");

    let out = env.forksync_ok(&work, &["sync", "--push"]);
    assert!(
        out.contains("1 new upstream commits, 2 downstream commits rebased"),
        "{out}"
    );

    // Mirror and rebased sync branch are pushed; main is untouched.
    assert_eq!(
        env.git(&origin, &["rev-parse", "upstream-master"]),
        new_upstream
    );
    assert_eq!(
        env.git(
            &origin,
            &["rev-list", "--count", "upstream-master..forksync/main"]
        ),
        "2"
    );
    assert_eq!(
        env.git(&origin, &["show", "forksync/main^^:a.txt"]),
        "two",
        "downstream commits sit directly on top of the new upstream"
    );

    let out = env.forksync_ok(&work, &["status", "-v"]);
    assert!(
        out.contains("2 downstream commits, 1 upstream commits behind"),
        "{out}"
    );
    assert!(out.contains("Downstream patch"), "{out}");

    let old_base = env.git(&upstream, &["rev-parse", "--short=12", "HEAD~"]);
    let old_main = env.git(&origin, &["rev-parse", "main"]);
    env.forksync_ok(&work, &["publish"]);
    assert_eq!(
        env.git(&origin, &["rev-parse", &format!("release-{old_base}")]),
        old_main
    );

    env.forksync_ok(&work, &["land", "main"]);
    let new_main = env.git(&origin, &["rev-parse", "main"]);
    assert_eq!(new_main, env.git(&origin, &["rev-parse", "forksync/main"]));

    // Publishing after the rebase creates a branch for the new base and keeps the old one.
    env.forksync_ok(&work, &["publish"]);
    let new_base = env.git(&upstream, &["rev-parse", "--short=12", "HEAD"]);
    assert_eq!(
        env.git(&origin, &["rev-parse", &format!("release-{new_base}")]),
        new_main
    );
    assert_eq!(
        env.git(&origin, &["rev-parse", &format!("release-{old_base}")]),
        old_main
    );

    let out = env.forksync_ok(&work, &["sync"]);
    assert!(out.contains("up to date"), "{out}");
}

#[test]
fn rebase_conflict_is_reported() {
    let env = Env::new();
    let (upstream, origin, work) = env.setup(REBASE_CONFIG);
    env.commit(&work, "a.txt", "downstream\n", "Downstream edit");
    env.git(&work, &["push", "-q", "origin", "main"]);
    env.commit(&upstream, "a.txt", "upstream\n", "Upstream edit");

    let out = env.forksync(&work, &["sync", "--push"]);
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("**conflict** applying"), "{stdout}");
    assert!(stdout.contains("Downstream edit in `a.txt`"), "{stdout}");
    assert!(
        env.git(&origin, &["branch", "--list", "forksync/main"])
            .is_empty(),
        "nothing is pushed for a conflicting branch"
    );
    // The worktree was cleaned up and the user's checkout is untouched.
    assert_eq!(env.git(&work, &["worktree", "list"]).lines().count(), 1);
    assert_eq!(env.git(&work, &["branch", "--show-current"]), "main");
}

#[test]
fn merge_mode() {
    let env = Env::new();
    let (upstream, origin, work) =
        env.setup(&REBASE_CONFIG.replace("release-branch = \"release-{sha}\"", "mode = \"merge\""));
    let upstream_head = env.commit(&upstream, "a.txt", "two\n", "Upstream 3");

    let out = env.forksync_ok(&work, &["sync", "--push"]);
    assert!(out.contains("1 downstream commits kept"), "{out}");
    let parents = env.git(&origin, &["rev-list", "--parents", "-n1", "forksync/main"]);
    let parents: Vec<_> = parents.split_whitespace().skip(1).collect();
    assert_eq!(
        parents,
        [env.git(&origin, &["rev-parse", "main"]), upstream_head]
    );
}

#[test]
fn base_marker_survives_rewritten_upstream() {
    let env = Env::new();
    let config = REBASE_CONFIG.replace(
        "release-branch = \"release-{sha}\"",
        "base-marker = \"Downstream initial commit\"",
    );
    let (upstream, _origin, work) = env.setup(&config);
    env.commit(&work, "c.txt", "downstream\n", "Downstream patch");
    env.git(&work, &["push", "-q", "origin", "main"]);

    // Rewrite every upstream commit so no hashes are shared any more.
    env.commit(&upstream, "a.txt", "two\n", "Upstream 3");
    let mut rewrite = env.cmd("git", &upstream);
    rewrite
        .args(["rebase", "-q", "--root", "--force-rebase"])
        .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z");
    assert!(rewrite.status().unwrap().success());

    let out = env.forksync_ok(&work, &["sync"]);
    assert!(out.contains("2 downstream commits rebased"), "{out}");
    assert_eq!(
        env.git(
            &work,
            &["rev-list", "--count", "upstream-master..forksync/main"]
        ),
        "2"
    );

    // Without the marker there is no common history to rebase from.
    std::fs::write(
        work.join("forksync.toml"),
        REBASE_CONFIG.replace("UPSTREAM", upstream.to_str().unwrap()),
    )
    .unwrap();
    let out = env.forksync(&work, &["sync"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("set base-marker"));
}

#[test]
fn local_rebase_command() {
    let env = Env::new();
    let (upstream, _origin, work) = env.setup(REBASE_CONFIG);
    env.commit(&work, "c.txt", "downstream\n", "Downstream patch");
    let new_upstream = env.commit(&upstream, "a.txt", "two\n", "Upstream 3");

    env.forksync_ok(&work, &["mirror"]);
    env.forksync_ok(&work, &["rebase"]);
    assert_eq!(env.git(&work, &["rev-parse", "HEAD~2"]), new_upstream);
}

#[test]
fn filtered_mirror() {
    let env = Env::new();
    if !env
        .cmd("git", env.tmp.path())
        .args(["filter-repo", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipping: git filter-repo is not installed");
        return;
    }

    let upstream = env.path("upstream");
    std::fs::create_dir(&upstream).unwrap();
    env.git(&upstream, &["init", "-q", "-b", "master"]);
    env.commit(&upstream, "lib/style/a.rs", "a\n", "Add style");
    env.commit(&upstream, "other/x.txt", "x\n", "Unrelated");

    let work = env.path("work");
    std::fs::create_dir(&work).unwrap();
    env.git(&work, &["init", "-q", "-b", "main"]);
    let origin = env.path("origin.git");
    env.git(
        env.tmp.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    env.git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    let config = format!(
        "[upstream]\nurl = {:?}\nfilter = {{ paths-file = \"style.paths\" }}\n\n\
         [[branch]]\nname = \"main\"\nupstream = \"master\"\nmirror = \"upstream\"\n\
         base-marker = \"Downstream initial commit\"\n",
        upstream.to_str().unwrap()
    );
    std::fs::write(work.join("forksync.toml"), config).unwrap();
    std::fs::write(
        work.join("style.paths"),
        "lib/style/\nregex:^lib/style/(.*)==>\\1\n",
    )
    .unwrap();
    env.git(&work, &["commit", "-q", "--allow-empty", "-m", "scratch"]);

    env.forksync_ok(&work, &["mirror", "--push"]);
    let first = env.git(&work, &["rev-parse", "upstream"]);
    assert_eq!(
        env.git(&work, &["ls-tree", "--name-only", "-r", "upstream"]),
        "a.rs"
    );
    assert_eq!(env.git(&work, &["rev-list", "--count", "upstream"]), "1");

    // Build main on top of the filtered history.
    env.git(&work, &["switch", "-q", "-C", "main", "upstream"]);
    std::fs::write(work.join(".gitignore"), "/.forksync\n").unwrap();
    for f in [".gitignore", "forksync.toml", "style.paths"] {
        env.git(&work, &["add", f]);
    }
    env.git(&work, &["commit", "-q", "-m", "Downstream initial commit"]);
    env.git(&work, &["push", "-q", "origin", "main"]);

    env.commit(&upstream, "lib/style/b.rs", "b\n", "More style");
    let out = env.forksync_ok(&work, &["sync", "--push"]);
    assert!(
        out.contains("1 new upstream commits, 1 downstream commits rebased"),
        "{out}"
    );
    assert_eq!(
        env.git(&work, &["rev-parse", "upstream~"]),
        first,
        "filtering is deterministic"
    );
    assert_eq!(
        env.git(&origin, &["ls-tree", "--name-only", "-r", "forksync/main"]),
        ".gitignore\na.rs\nb.rs\nforksync.toml\nstyle.paths"
    );
}

#[test]
fn commit_from_copies_authorship() {
    let env = Env::new();
    let (upstream, _origin, work) = env.setup(REBASE_CONFIG);
    let mut commit = env.cmd("git", &upstream);
    std::fs::write(upstream.join("d.txt"), "d\n").unwrap();
    env.git(&upstream, &["add", "d.txt"]);
    commit
        .args(["commit", "-q", "-m", "Port me\n\nDetails."])
        .env("GIT_AUTHOR_NAME", "Alice")
        .env("GIT_AUTHOR_EMAIL", "alice@example.com");
    assert!(commit.status().unwrap().success());
    let sha = env.git(&upstream, &["rev-parse", "HEAD"]);

    std::fs::write(work.join("d.txt"), "d\n").unwrap();
    env.git(&work, &["add", "d.txt"]);
    env.forksync_ok(
        &work,
        &[
            "commit-from",
            &sha,
            "--lookup-repo",
            upstream.to_str().unwrap(),
        ],
    );
    assert_eq!(
        env.git(&work, &["log", "-1", "--format=%an <%ae>|%B"]),
        "Alice <alice@example.com>|Port me\n\nDetails."
    );
    assert_eq!(
        env.git(&work, &["log", "-1", "--format=%ad"]),
        env.git(&upstream, &["log", "-1", "--format=%cd"])
    );
}

#[test]
fn init_writes_config_and_workflow() {
    let env = Env::new();
    let work = env.path("work");
    std::fs::create_dir(&work).unwrap();
    env.git(&work, &["init", "-q"]);
    env.forksync_ok(
        &work,
        &[
            "init",
            "--upstream",
            "https://github.com/rust-windowing/winit",
            "--branch",
            "main=master",
            "--workflow",
        ],
    );
    let config = std::fs::read_to_string(work.join("forksync.toml")).unwrap();
    assert!(config.contains("upstream = \"master\""));
    let workflow = std::fs::read_to_string(work.join(".github/workflows/forksync.yml")).unwrap();
    assert!(workflow.contains("args: mirror --push"));
    assert_eq!(
        std::fs::read_to_string(work.join(".gitignore")).unwrap(),
        "/.forksync\n"
    );
}
