---
title: "Jujutsu"
slug: docs/jujutsu
---

`approbo jj` reviews a Jujutsu revision:

```sh
approbo jj          # the working-copy commit (@)
approbo jj @-       # its parent
approbo jj xyz      # any revision jj understands
```

approbo runs `jj diff --git` in your workspace and opens the result for review.
Like a [patch](pager.md#patch-files), the review is feedback only and prints
your notes when you submit.

In a colocated workspace (one with a `.git` directory), approbo reads full
files from git so full-file view and highlighting work normally. In
non-colocated workspaces, it builds each file from the diff.

`jj` must be on your `PATH`.
