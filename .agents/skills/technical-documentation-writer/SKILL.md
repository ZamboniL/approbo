---
name: technical-documentation-writer
description: Style guide and checklist for writing approbo's documentation. Use every time you create or edit anything under site/src/content/docs/ (the Starlight docs in the Astro site), the landing page in site/src/pages/, README.md or CONTRIBUTING.md, including small edits that keep the docs in step with a code change (a new flag, key, config option, command, language pack or feedback-message change).
---

# Technical documentation writer

approbo's docs are Markdown pages in `site/src/content/docs/`, built by
Starlight as part of the Astro site in `site/` (the sidebar is in
`site/astro.config.mjs`), plus `README.md` and `CONTRIBUTING.md`. Each page's
title lives in its frontmatter, not in a `#` heading, next to
`slug: docs/<file name>`, which serves the page under `/docs/`. Link between
pages by file name (`[Keys](keys.md)`); the build turns those links into site
URLs. Read this before writing any of them.

## The models

Write like these two, not like a product landing page.

### Jujutsu docs (https://docs.jj-vcs.dev/latest/)

- **Explain the model first, then the commands.** Say what a concept *is* before
  listing commands, so the commands follow naturally. For approbo: say once that
  approbo keeps its own record of approved hunks and never edits your files or
  git, and approvals, rejections, and `approbo reset` all make sense from there.
- **Calm, plain voice.** Speak to the reader as "you". Write full sentences.
  Hold opinions without selling. State plainly where approbo differs from other
  tools without claiming to be better.
- **Show real sessions.** Give a command, then its real output, then a sentence
  or two on what to notice.
- **Be honest about limits.** Name rough edges and missing features directly,
  near the feature they affect.

### PHP manual (https://www.php.net/manual/)

- **Reference pages share one fixed shape.** Every entry uses the same sections
  in the same order so you know where to look before you open the page.
- **Every parameter is documented.** Give its type, its default, what it does,
  and meaningful edge cases.
- **Every example runs.** Keep snippets complete and accurate, with real output.
- **Notes and warnings are rare,** so they still get noticed when they appear.

### Tone: casual and clear

Keep the structure and accuracy of jj and PHP, but write in a natural, casual
voice, like a colleague explaining the tool at their desk.

- Use contractions ("it's", "you'll", "don't"), "you" for the reader, and "we"
  for the project ("we'd rather you open an issue first").
- Use everyday words: "use", "pick", "skip", "start", "show". Avoid "utilize",
  "select", "omit", "initiate", and "display".
- Use plain language instead of git or UI jargon. Say "your uncommitted changes"
  or "the buttons on the right" rather than "the working tree's old side" or
  "the segmented bar", unless exact git terminology is needed.
- Use short sentences, the way you'd say them. "If the window doesn't open,
  check the hooks first."
- Casual doesn't mean sloppy. Every sentence still has a subject and a verb,
  every fact is exact, and the DON'Ts below still apply. Avoid hype, slang,
  jokes, or filler.

### How this maps onto approbo

| Page kind | Model | Shape |
|---|---|---|
| Concepts (`how-it-works`, `reviewing`, `feedback`) | jj | the idea, then how it behaves, then an example |
| Reference (`cli`, `keys`, `configuration`, `notes-format`) | PHP | consistent structure per entry: synopsis, what it does, options and defaults, example |
| Task pages (`install`, `quick-start`, `claude-code`, `troubleshooting`) | jj tutorial | numbered steps the reader runs, with what they should see |
| README | — | what approbo is, one install path, one screenshot, links into the docs |
| CONTRIBUTING | — | for contributors only: layout, rules, checks, how to send a change |

## DO

- **Say what you mean literally.** "Approving a hunk hides it from future
  reviews until that code changes again" is clearer than "Decisions are stateful
  operations".
- **Write full sentences, with articles and verbs.** "Shows the unchanged lines
  between hunks" is better than "full file: unchanged code between the hunks".
  Tables may use short phrases; paragraphs may not.
- **Keep table cells scannable.** One short phrase or sentence per cell. If an
  item needs a multi-sentence explanation, put it in prose below the table.
- **Define a term the first time it appears,** link to the page that owns it,
  and keep using the same word. A hunk isn't sometimes a "change" and sometimes
  a "chunk".
- **Check every fact against the code** (`src/main.rs`, `src/commands/`,
  `src/config.rs`, `--help` output) before writing it down. Run the command if
  you can and paste real output.
- **Put each fact on one page** and link to it from everywhere else. When a
  feature or behavior changes, search the rest of `site/src/content/docs/` for
  stale mentions (especially `cli.md`, `files.md`, `other-tools.md`,
  `limitations.md`, and `troubleshooting.md`).
- **Lead with the common case.** Put the command most people need first and
  options after it.
- **Keep headings plain and descriptive.** "Commenting on lines", not
  "Line comments: precision feedback". Keep command headings short
  (``### `approbo reset` `` rather than ``### `approbo reset [PATH]` ``) so
  heading anchors stay stable.
- **Keep code fences tagged** (`sh`, `toml`, `json`). Tag output as `text`.
- **Update the sidebar in `site/astro.config.mjs`** when you add, rename, or
  remove a page.
- **When you change a flag, key, option, command, language pack, or the feedback
  message,** update the README, the matching `site/src/content/docs/` page, and
  the `--help` text in the same change.

## DON'T (common AI pitfalls)

- **Bold lead-in on every bullet.** `- **It starts fast.** It's a single
  binary...` turns lists into ad copy. Use a plain list, table, or paragraph
  instead. Reserve bold for the one thing on a page the reader must not miss.
- **Marketing voice.** Avoid "seamless", "powerful", "blazing fast",
  "effortless", "robust", "stays out of the way", "simply", "just", "easily".
  Describe what approbo does and let the reader judge it.
- **Feature-list padding.** Avoid "Why approbo?" or "Key features" bullet lists.
  Say what it does in a short paragraph and show a screenshot.
- **Algebraic contrasts.** Avoid formulas like "It's not X, it's Y", "X, not Y",
  "Not just X, but Y", or "Think of it as X for Y". State what the thing is
  directly. Keep a contrast only when a reader would genuinely assume the wrong
  thing, and explain it in a full sentence.
- **Groups of three.** "Fast, focused and flexible." Real lists are rarely
  always three items long.
- **Telegraphic compression.** Don't drop articles and verbs to look terse
  ("Flagged files first, most severe first; lockfiles last, folded.").
- **Colon-and-semicolon chains** in place of sentences. Write two sentences.
- **Rhetorical questions as headings or openers** ("Why does this matter?").
  Troubleshooting entries are the exception: there, the heading states the
  symptom.
- **Restating the heading** in the first sentence, or ending a section with a
  summary of what it just said.
- **Throat-clearing:** "This page covers...", "In this section we will...",
  "It's worth noting that...". Start with the content.
- **Hedging and filler:** "generally", "typically", "in most cases" when the
  behavior is exact. Check the code and state what actually happens.
- **Excess internal detail in user docs.** Module names, data structures,
  internal byte limits, polling intervals, regex enumerations, and storage
  filenames belong in `CONTRIBUTING.md` or `files.md`, not in conceptual or
  getting-started pages. If a user can run a command like
  `approbo setup --hooks --dry-run` to see generated JSON, point to that instead
  of pasting 30 lines of raw JSON.
- **Made-up details.** Never invent flags, config keys, output, version numbers,
  or platform behavior you didn't verify in the code.
- **Emoji, decorative em-dashes, and sprinkled "Note:"/"Tip:" boxes.** One
  admonition per page at most.
- **Copying content between pages** instead of linking to it.
- **Describing the change instead of the current behavior.** Write how approbo
  works now; "approbo now supports..." and "previously..." belong in release
  notes or commit messages.

## Before and after

Before:

```markdown
- **Decisions are non-destructive.** Approving records the hunk in
  `.git/approbo/approved.json`. Rejecting leaves the working tree intact.
```

After:

```markdown
Approving a hunk hides it from future reviews until that code changes again.
Rejecting a hunk leaves your files untouched and sends your reason to the agent
so it can fix the code.
```

Before (keys table cell): `full file: unchanged code between the hunks`

After: `toggle full-file view (shows unchanged lines between hunks)`

## Reference entry template (PHP-style)

Use this shape for commands in `cli.md` and options in `configuration.md`. Skip
any section that doesn't apply.

````markdown
### `approbo show`

```text
approbo show [REV] [OPTIONS] [-- PATH...]
```

Reviews one commit (default `HEAD`) against its first parent. Feedback only.

```sh
approbo show HEAD~2
```
````

## Checklist before you finish

1. Read the changed text out loud. Does any sentence sound like an ad, like
   shorthand notes, or like code internals?
2. Search the changed files for `**` at the start of a list item, for "just",
   "simply", "seamless", or "utilize", for "not X, it's Y" contrasts, and for
   em-dashes (`—`).
3. Verify every command, flag, key, config option, and path against the code or
   `--help`, and check related pages for stale references to the old behavior.
4. Make sure each fact lives on one page and is linked from the others, and that
   renaming any heading didn't break `#anchor` links in other pages.
5. If you added or renamed a page, update the sidebar in `site/astro.config.mjs`.
6. Run `pnpm build` in `site/` (after `pnpm install`) to catch broken links or
   anchors. If Node/pnpm isn't available, validate all relative `.md` links and
   `#anchor` targets with a script before finishing.
