---
title: "Notes file format"
slug: docs/notes-format
---

[Agent notes](agent-notes.md) are stored in `.git/approbo/notes.json`, and both
`approbo note --stdin` and `--agent-context FILE` accept the same JSON format.
It matches the agent-context format used by the Hunk review tool, so files
written for Hunk work in approbo without changes.

## Standard notes format

```json
{
  "version": 1,
  "summary": "Refill the limiter in proportion to elapsed time.",
  "files": [
    {
      "path": "src/limiter.rs",
      "summary": "Proportional refill for the token bucket",
      "annotations": [
        {
          "newRange": [30, 33],
          "summary": "Refill by elapsed time instead of all at once",
          "rationale": "A burst after a long idle period used to refill everything.",
          "author": "Claude",
          "confidence": "medium"
        },
        { "oldRange": [29, 30], "summary": "The old all-at-once refill" },
        { "hunk": 1, "summary": "Temporary debug output" },
        { "summary": "A note on the whole file" }
      ]
    }
  ]
}
```

| Field | Required | Meaning |
|---|---|---|
| `version` | no | `1` |
| `summary` | no | overall summary shown in the Turn overview |
| `files[].path` | yes | path relative to the repository root, using `/` (either path works for renames) |
| `files[].summary` | no | file summary shown under the file heading |
| `annotations[].summary` | yes | note headline |
| `annotations[].newRange` | no | 1-based inclusive `[first, last]` lines in the new file |
| `annotations[].oldRange` | no | same, for the old file |
| `annotations[].hunk` | no | 1-based hunk number (approbo extension) |
| `annotations[].rationale` | no | extra reasoning shown under the headline |
| `annotations[].author` | no | author label (defaults to `Agent`) |
| `annotations[].confidence` | no | `low`, `medium`, or `high` |
| `annotations[].session` | no | the agent session that wrote it (approbo extension); only that session's review shows it |
| `tour[]` | no | guided tour steps: `title`, `path`, and optional `description`, `newRange`, `hunk` and `session` |
| `sessionSummaries` | no | overall summary per session id (approbo extension), shown instead of `summary` in that session's review |

Notes with a line range attach to the hunk containing those lines (or the
nearest hunk); notes without a range or hunk attach to the file. `approbo note`
fills in `session` (and files a `summary` under `sessionSummaries`) when it runs
inside an agent session; notes without one show in every review. Extra fields
(like Hunk's `id`, `tags`, or `createdAt`) are ignored, and a bare JSON array
of `files` entries is also accepted.

Invalid inputs (missing `path`, empty `summary`, or invalid line ranges) are
rejected as a whole without saving any notes.

## Live-comment batch format

`approbo note --stdin` and `--agent-context` also accept Hunk's flat batch
format:

```json
{ "comments": [
  { "filePath": "README.md", "newLine": 103, "summary": "Tighten this wording" },
  { "filePath": "src/a.rs", "hunk": 2, "summary": "Why this changed", "rationale": "..." }
] }
```

Each item requires `filePath` and `summary`, and accepts `newLine`, `oldLine`,
or `hunk` (`hunkNumber`), plus optional `rationale` and `author`.
