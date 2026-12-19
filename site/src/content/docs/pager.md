---
title: "Patches, git's pager and difftool"
slug: docs/pager
---

These commands let you pass a diff to approbo as text instead of reading from a
repository directly. All of them are feedback only.

## Patch files

```sh
approbo patch change.patch
git diff main | approbo patch
curl -sL https://github.com/owner/repo/pull/123.diff | approbo patch -
```

`approbo patch` reads a unified diff from a file, or from stdin when you pass
`-` or no argument. It handles git-style and plain diffs (including colored
output, renames, copies, mode changes, symlinks, and binary files) and works
outside a git repository too.

When you run it inside a repository that has the patch's original files,
full-file view and syntax highlighting work the same as in a normal git review.
Otherwise, approbo rebuilds each file from the patch itself while keeping line
numbers accurate.

If a patch modifies the same file multiple times in sequence (like `git log -p`),
approbo combines consecutive edits into the net change for that file.

## git's pager

Set approbo as your git pager so `git diff`, `git show`, `git log -p`, and
`git stash show -p` open in a review:

```sh
git config --global core.pager "approbo pager"
```

Pager reviews open in the terminal by default; add `--gui` to open the window
instead.

Output that isn't a diff (like `git log` or `git branch`), or diffs larger than
16 MB, pass through to your regular pager (`$APPROBO_TEXT_PAGER`, then
`$PAGER`, then `less -R` or `more` on Windows). Untracked files don't appear in
`git diff`, so they won't appear in pager reviews either; use a plain `approbo`
for those.

If you'd rather keep your usual pager and invoke approbo only on demand, add
git aliases instead:

```sh
git config --global alias.vdiff '-c core.pager="approbo pager" diff'
git config --global alias.vshow '-c core.pager="approbo pager" show'
```

To unset approbo as your pager later:

```sh
git config --global --unset core.pager
```

## git's difftool

```sh
git config --global diff.tool approbo
git config --global difftool.approbo.cmd 'approbo difftool "$LOCAL" "$REMOTE" "$MERGED"'
git config --global difftool.prompt false
git difftool
```

git runs approbo once per changed file, opening each file in its own review.
