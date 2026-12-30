# forksync

Keep a long-lived soft fork in sync with its upstream repository.

`forksync` mirrors upstream branches into the fork (optionally filtering upstream history to a
subset of paths), then rebases or merges the fork's own commits onto them. Run it locally, or let
the bundled GitHub Action open a PR for every clean sync and an issue for every conflict.

It generalises the scripts [servo/stylo](https://github.com/servo/stylo) uses to track
mozilla-central, so that each fork only needs a config file and a short workflow.

## Install

```sh
cargo install --locked --git https://github.com/nicoburns/forksync
```

Requires `git`. Filtering also needs `python3` (`git-filter-repo` is used if installed, and
downloaded otherwise). `--pr`/`--issue` need the [GitHub CLI](https://cli.github.com/).

## Setup

```sh
forksync init --upstream https://github.com/rust-windowing/winit \
  --branch main=master --branch v0.31.x=v0.31.x --workflow
```

This writes `forksync.toml`, adds `/.forksync` (the cache directory) to `.gitignore`, and with
`--workflow` writes `.github/workflows/forksync.yml`.

## Configuration

```toml
remote = "origin"        # downstream remote (default)
cache-dir = ".forksync"  # caches and temporary worktrees (default)

[upstream]
url = "https://github.com/mozilla-firefox/firefox.git"
# Optional: rewrite upstream with `git filter-repo --paths-from-file`
filter = { paths-file = "style.paths" }

[[branch]]
name = "main"            # downstream branch
upstream = "main"        # upstream branch it tracks
mode = "rebase"          # "rebase" (default) or "merge"
mirror = "upstream"      # branch holding upstream history (default: "upstream-<upstream>")
sync-branch = "forksync/main"  # where syncs are proposed (default)
# First downstream commit. Needed if upstream hashes can change (e.g. when the filter changes);
# otherwise the merge-base with upstream is used.
base-marker = "Servo initial downstream commit"
# Rebase mode: archive the old branch before landing. `{date}` is the old upstream base's
# author date (YYYY-MM-DD), `{sha}` its hash.
archive = "{date}"
```

Without a filter the mirror is a plain copy of upstream, so hashes are stable and no
`base-marker` is needed. Filtering is deterministic, so filtered hashes are also stable as long
as the paths file does not change.

## Commands

| Command | Does |
|---|---|
| `forksync mirror [--push]` | Fetch (and filter) upstream into the mirror branches |
| `forksync status [--fetch] [-v]` | Downstream commits and how far behind upstream each branch is |
| `forksync rebase [--branch B] [--onto REV] [-- -i]` | Rebase HEAD's downstream commits onto the mirror. Continue/abort with plain `git rebase` |
| `forksync sync [--push] [--pr] [--issue]` | Mirror, then rebase/merge each branch into its sync branch in a temporary worktree. Exits with 2 on conflicts |
| `forksync land <branch> [--from REV] [--dry-run]` | Archive the old branch (if configured) and force-push the rebased sync branch over it |
| `forksync commit-from <commit> [--lookup-repo PATH]` | Commit staged changes with another commit's author, date and message (author of the merged branch for merge commits) |

All commands accept `-b/--branch` to limit them to some branches.

## Landing syncs

- **Merge mode:** merge the sync PR with a merge commit.
- **Rebase mode:** the sync branch rewrites history, so the PR is for review and CI only. Once it
  passes, run `forksync land <branch>`, which archives the old branch and force-pushes (with
  lease) the sync branch over it.

When a sync conflicts, `--issue` opens an issue naming the commit and files, with the commands to
resolve it locally. The issue is closed automatically once the branch syncs cleanly.

## GitHub Action

```yaml
- uses: actions/checkout@v7
  with:
    fetch-depth: 0
    token: ${{ secrets.FORKSYNC_TOKEN }}
- uses: nicoburns/forksync@main
  with:
    token: ${{ secrets.FORKSYNC_TOKEN }}
    args: sync --push --pr --issue  # default
```

The action builds `forksync`, caches the upstream clone, sets a git identity if none is set, and
runs it. Pushes made with the default `GITHUB_TOKEN` do not trigger CI on the sync PR and cannot
update files in `.github/workflows`. Use a GitHub App or personal token with `contents`,
`pull-requests`, `issues` and `workflows` write access instead.

## License

MIT OR Apache-2.0
