---
title: "Language packs"
slug: docs/language-packs
---

A language pack teaches approbo the conventions of one programming language:
how it writes tests, assertions, comments, and function definitions; what
counts as debug output or an escape hatch; which files are lockfiles or tool
configs; and which commands run its tests, linters, and builds. Packs power
most [risk flags](risk-flags.md), the [Turn overview](turn.md)'s check status,
and symbol navigation (jumping to a symbol and peeking its definitions).

## The built-in packs

| Pack | Covers |
|---|---|
| `rust` | `.rs` |
| `javascript` | `.js`, `.jsx`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts` |
| `python` | `.py`, `.pyi` |
| `go` | `.go` |
| `java` | `.java`, `.kt`, `.kts` (Java and Kotlin) |
| `ruby` | `.rb`, `.rake` |
| `shell` | `.sh`, `.bash`, `.zsh`, and scripts with a shell shebang |
| `css` | `.css`, `.scss`, `.less` |
| `php` | `.php`, `.phtml` (excluding `.blade.php`) |
| `general` | language-agnostic commands, noise, and config files (`make`, `vendor/`, `.gitlab-ci.yml`) |

To add a pack or override a built-in one without rebuilding approbo, put it in
a [plugin](plugins.md). To contribute a built-in pack to approbo itself, follow
[Add a language pack](#add-a-language-pack).

## See what the packs make of something

`approbo pack` lets you test how the packs classify a diff, a shell command, or
command output without opening a review:

```sh
approbo pack flags [PATH...]       # list risk flags on unreviewed changes
approbo pack command cargo test    # prints test, lint, build, or other
cargo test 2>&1 | approbo pack output   # prints failed or passed
```

To check many at once, `approbo pack command` with no command reads one per
line from stdin, and `approbo pack output -z` reads outputs that each end with a
NUL byte. Both print one result per line.

## Add a language pack

This adds a built-in pack to approbo. For a personal pack, create a
[plugin](plugins.md) instead.

1. Create `src/packs/<name>.toml`, starting from the closest existing pack
   (`php.toml` and `rust.toml` show most of the [format](#the-pack-format)).
2. Register it in `BUILTIN` in `src/packs/mod.rs`:

   ```rust
   ("kotlin", include_str!("kotlin.toml")),
   ```

3. Add test cases in `tests/packs/<name>.toml` (a positive and negative case
   for each pattern, plus `[[command]]` and `[[output]]` cases if applicable).
   See [`tests/packs/README.md`](https://github.com/ZamboniL/approbo/blob/main/tests/packs/README.md).
4. Run the tests:

   ```sh
   cargo test --test packs -- kotlin/
   cargo test
   ```

5. Try it on a real change with `cargo run -- pack flags` and `cargo run -- .`.

## The pack format

A pack is a TOML file. Every key except `version` and `name` is optional, and
unknown keys are errors. Regex patterns use
[fancy-regex](https://docs.rs/fancy-regex) syntax (write them in single quotes
`'...'` so backslashes don't need escaping). Globs match paths relative to the
repository root.

Here's the complete `css` pack as an example:

```toml
version = 1
name = "css"
extensions = ["css", "scss", "less"]
grammars = ["css", "scss", "less"]

noise = ["**/*.min.css"]
config = ["**/.stylelintrc*", "**/stylelint.config.*"]

[commands]
failure = ['✖ [1-9]\d* problems?']
lint = ["stylelint"]

[[rule]]
kind = "escape_hatch"
pattern = '!important\b'
```

### Top-level keys

| Key | Type | Meaning |
|---|---|---|
| `version` | integer | format version; must be `1` |
| `name` | string | pack name (matches the file name) |
| `extensions` | strings | file extensions covered, without the dot |
| `grammars` | strings | grammar names covered (useful for shebang scripts; check with `approbo lang FILE`) |
| `exclude` | globs | paths to exclude even if their extension matches (`**/*.blade.php`) |
| `line_comments` | strings | line-comment prefixes |
| `doc_comments` | strings | doc-comment prefixes (treated as prose even when they contain code) |
| `use_grammar` | bool | use the syntax grammar to separate code, strings, and comments (default `true`; set `false` if the grammar over-matches strings, as in shell) |
| `single_quote_strings` | bool | treat `'...'` as strings (default `true`; `false` in Rust because of lifetimes) |
| `raw_strings` | bool | recognize Rust `r"..."` and `r#"..."#` strings (default `false`) |
| `test_region` | string | marks inline test regions; currently only `"cfg_test_mod"` |
| `noise` | globs | lockfiles, generated files, and vendored paths to fold and sort last |
| `test_paths` | globs | test files and directories (suppresses `debug` and `escape_hatch`, flags deletion as `test_removed`) |
| `config` | globs | tool config files that raise `ci_config` |
| `common_names` | strings | function names too common for caller searches (`new`, `__construct`) |
| `keywords` | strings | language keywords, sorted last when picking identifiers with `d` |

### `[roles]`

Lists of regular expressions used by approbo's built-in checks:

| Key | Matches |
|---|---|
| `test_def` | a line defining a test |
| `assert` | a line with an assertion (used for `assert_weakened`) |
| `definition` | a function definition capturing the name as `(?<n>...)` (also used by `@` quick-open and `d`) |
| `method` | a method definition (called on a receiver rather than by bare name) |
| `swallow_open` | an error handler left open at the end of a line (`except:`, `catch (e) {`) |
| `swallow_body` | a no-op body on the next line (`pass`, `}`) |
| `code_like` | comment text that looks like code (used for `commented_out`) |

### `[signature]`

Describes function signature syntax so reformatted signatures aren't flagged as
changed parameters:

| Key | Default | Meaning |
|---|---|---|
| `params` | `"()"` | parameter brackets (or `""` for space-separated parameters) |
| `ends` | `"{;"` | characters that end a signature outside its parameters |

### `[commands]`

Command prefixes used to classify what the agent ran in the Turn overview:

| Key | Meaning |
|---|---|
| `test` | test runners (`cargo test`, `pytest`) |
| `lint` | linters and static checks (`cargo clippy`, `ruff`) |
| `build` | compilers and build tools (`cargo build`, `tsc`) |
| `install` | package install commands (classified as `other` even if they mention a test tool) |
| `failure` | regex patterns for failure output, catching errors hidden by pipes |

### `[[manifest]]`

Dependency manifests where added lines inside dependency sections raise
`dependency`:

| Key | Meaning |
|---|---|
| `file` | file name glob (`Cargo.toml`, `requirements*.txt`) |
| `format` | `toml`, `json`, `yaml`, `lines`, or `any` |
| `dependencies` | table names, keys, or line prefixes that hold dependencies |

### `[[rule]]`

Custom flag rules matched against added lines:

| Key | Meaning |
|---|---|
| `kind` | `test_skipped`, `assert_weakened`, `error_swallowed`, `escape_hatch`, `todo`, or `debug` |
| `pattern` | one regex or a list of regexes |
| `on` | `code` (default: ignores strings and comments), `comment`, or `raw` |

### `[[symbol]]`

Non-function definitions (types, constants, modules, macros) shown in `@`
quick-open and recognized as definitions by `d`. First match wins:

| Key | Meaning |
|---|---|
| `kind` | `struct`, `enum`, `trait`, `interface`, `class`, `type`, `const`, `module`, or `macro` |
| `pattern` | one regex or a list of regexes capturing the name as `(?<n>...)` |

```toml
[[symbol]]
kind = "struct"
pattern = '^\s*(pub(\([^)]*\))?\s+)?(struct|union)\s+(?<n>\w+)'
```
