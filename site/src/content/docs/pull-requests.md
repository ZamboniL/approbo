---
title: "Pull requests"
slug: docs/pull-requests
---

`approbo pr` fetches a GitHub pull request or GitLab merge request into your
local repository and opens it for review:

```sh
approbo pr 123
approbo pr owner/repo#123
approbo pr https://github.com/owner/repo/pull/123
approbo pr https://gitlab.com/group/project/-/merge_requests/45
```

approbo fetches the request using plain `git fetch`, so public repositories
need no token or extra CLI. It diffs the branch from where it left its base
branch, matching GitHub's "Files changed" view.

Because the commits are fetched locally, full-file view, syntax highlighting,
and the [callers check](risk-flags.md#the-callers-check) all work normally. The
review is feedback only and snapshots the pull request when you run the
command; run it again to pick up newer commits.

## Which remote

For `owner/repo#N` and URLs, approbo uses the matching remote if you have one,
or fetches from `https://<host>/owner/repo.git`. For a bare number, it uses
`origin` (or your first remote). Private repositories use your normal git
credentials.

## Which base branch

approbo picks the base branch in this order:

1. `--base BRANCH`, if provided.
2. What `gh pr view` reports, when the GitHub CLI is installed and signed in.
3. The remote's default branch.
4. `main`, then `master`.

## Post the review to GitHub

```sh
approbo pr 123 --post
```

With `--post`, submitting also publishes your review to GitHub using the
[GitHub CLI](https://cli.github.com/) (`gh`, signed in):

- rejections, comments, and questions become review comments on the changed
  lines;
- line comments keep their exact lines or ranges;
- whole-file comments and your general message go into the review body.

The review requests changes if you rejected anything, approves if you approved
every hunk with no notes, and comments otherwise (if you made no decisions and
wrote nothing, nothing is posted). On your own pull requests, where GitHub
disallows self-approval or requesting changes, approbo posts a comment instead.
If posting fails, approbo saves the review in `.git/approbo-review-N.json` and
prints a `gh api` command you can retry.

`--post` only supports GitHub.
