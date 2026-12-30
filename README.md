# forksync

Keep a long-lived soft fork in sync with its upstream repository.

`forksync` generalises the scripts and workflows [servo/stylo](https://github.com/servo/stylo)
uses to track mozilla-central, so that each fork only needs a config file and a short workflow:

- A scheduled job mirrors upstream branches into the fork (optionally filtering upstream history
  to a subset of paths), like stylo's `upstream` branch.
- Maintainers rebase (or merge) the fork's own commits onto the mirror with `forksync rebase`,
  like stylo's `start-rebase.sh`.
- On every push, `forksync publish` points a release branch named after the upstream base (e.g.
  `2026-12-01`) at the branch, like stylo's dated branches, so dependents can pin a stable name.
- Optionally, `forksync sync` attempts the rebase/merge automatically and opens a PR for a clean
  result or an issue for a conflict.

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
# Release branch kept pointing at this branch by `forksync publish`, one per upstream base.
# `{date}` is the upstream base's author date (YYYY-MM-DD), `{sha}` its abbreviated hash.
release-branch = "{date}"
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
| `forksync publish [--dry-run]` | Force-push each branch to its `release-branch` for its current upstream base |
| `forksync sync [--push] [--pr] [--issue]` | Mirror, then rebase/merge each branch into its sync branch in a temporary worktree. Exits with 2 on conflicts |
| `forksync land <branch> [--from REV] [--dry-run]` | Force-push (with lease) the rebased sync branch over the branch |
| `forksync commit-from <commit> [--lookup-repo PATH]` | Commit staged changes with another commit's author, date and message (author of the merged branch for merge commits) |

All commands accept `-b/--branch` to limit them to some branches.

## Syncing

The manual flow, as for stylo:

```sh
forksync mirror           # or wait for the scheduled job to update the mirror
git switch main
forksync rebase           # add `-- -i` for an interactive rebase; continue with `git rebase --continue`
git push --force-with-lease origin main
```

With `forksync sync --push --pr --issue` (opt-in in the workflow) the rebase or merge is attempted
on a schedule instead:

- **Clean, merge mode:** merge the sync PR with a merge commit.
- **Clean, rebase mode:** the sync branch rewrites history, so the PR is for review and CI only.
  Once it passes, run `forksync land <branch>`.
- **Conflict:** an issue names the commit and files, with the commands to resolve it locally. It
  is closed automatically once the branch syncs cleanly.

## GitHub Action

```yaml
- uses: actions/checkout@v7
  with:
    fetch-depth: 0
    token: ${{ secrets.FORKSYNC_TOKEN }}
- uses: nicoburns/forksync@main
  with:
    token: ${{ secrets.FORKSYNC_TOKEN }}
    args: mirror --push  # default
```

`forksync init --workflow` writes a workflow that runs `mirror --push` daily and, if any branch has
a `release-branch`, `publish` on pushes to those branches. The action builds `forksync`, caches the
upstream clone, sets a git identity if none is set, and runs it. Pushes made with the default `GITHUB_TOKEN` do not trigger CI on the sync PR and cannot
update files in `.github/workflows`. Use a GitHub App or personal token with `contents`,
`pull-requests`, `issues` and `workflows` write access instead.

## License

MIT OR Apache-2.0
