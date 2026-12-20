---
title: "Risk flags"
slug: docs/risk-flags
---

Risk flags highlight hunks and files that deserve a closer look: a deleted
test, a swallowed error, or a possible secret. Because approbo finds them with
pattern matching, treat them as pointers rather than proof: they can miss
issues or flag harmless code. Risk flags are only for you and aren't sent to
the agent unless you enable the [`gate`](configuration.md#gate) option for hook
reviews.

Flags appear in the file heading, the file rail, and above the flagged hunk,
colored by severity. Flagged files sort to the top of the review. To list flags
for your unreviewed changes without opening a review, run:

```sh
approbo pack flags
```

```text
Cargo.toml	dependency
```

## The flags

| Name | Shown as | Severity | Raised when |
|---|---|---|---|
| `secret` | possible secret | high | an added line looks like an API key, token, private key header, or a hardcoded secret value |
| `test_removed` | test removed | high | a test definition is removed, or a test file is deleted ([Deleted files](#deleted-files)) |
| `test_skipped` | test skipped | high | a test is marked as skipped (`#[ignore]`, `.skip(`, etc.) |
| `assert_weakened` | assertions removed | high | a hunk removes more assertions than it adds, or adds an assertion that can't fail |
| `error_swallowed` | error swallowed | high | an empty error handler is added (`except: pass`, empty `catch`) |
| `ci_config` | CI or tooling config | high | a CI workflow or linter, formatter, or type-checker config changes |
| `dependency` | dependencies changed | medium | a line is added inside the dependency section of a manifest (`Cargo.toml`, `package.json`, `requirements.txt`, etc.), or a lockfile moves a package to a new major version |
| `package_source` | new package source | high | a lockfile gets a package from a git repository or registry it didn't use before ([Lockfiles](reviewing.md#lockfiles)) |
| `callers` | callers not updated | medium | a function's parameters change while untouched files still call it |
| `escape_hatch` | escape hatch | medium | an added line bypasses type checks or error handling (`unwrap()`, `any`, `@ts-ignore`, `#[allow(...)]`) |
| `large_deletion` | large deletion | medium | a hunk removes at least 30 lines and adds fewer than a third as many |
| `large_binary` | large binary | medium | a binary file of 1 MB or more is added, or a binary file grows to 1 MB or more and at least twice its old size |
| `todo` | TODO left | low | an added comment contains `TODO`, `FIXME`, `XXX`, or `HACK` |
| `debug` | debug output | low | an added line prints debug output (`dbg!`, `console.log`, `var_dump`, etc.) |
| `commented_out` | commented-out code | low | an added comment looks like commented-out code |

Debug output and escape hatches inside test files don't raise flags.

## Which files get which flags

General checks (`secret`, `todo`, `large_deletion`, `large_binary`, deleted test files, CI
configs, and dependency manifests) run on every file. Lockfiles are noise, so
the only flags they get are major updates and new package sources. Language-specific flags
come from approbo's [language packs](language-packs.md) and only run on
matching files, so JavaScript's `.skip(` won't flag a Rust iterator.

approbo includes packs for Rust, JavaScript/TypeScript, Python, Go,
Java/Kotlin, PHP, Ruby, shell, and CSS. Files in other languages still get the
general flags.

Code patterns use the file's syntax grammar to tell code apart from strings and
comments, so `unwrap()` inside a string won't trigger a flag, and `TODO` only
triggers inside a comment.

## The callers check

When a hunk changes a function's parameters, approbo searches unmodified files
for calls to that function by name. It skips very common names (`new`,
`default`, `__construct`), skips functions whose name appears in multiple
definitions, and ignores signatures that were only reformatted across lines.

## Deleted files

Deleting a whole file doesn't trigger per-line flags like `assert_weakened` or
`large_deletion`, since the diff already shows the entire file is gone. The one
exception is a deleted test file, which raises `test_removed` (test fixtures
and data files don't count).
