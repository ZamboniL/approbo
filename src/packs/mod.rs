// SPDX-License-Identifier: GPL-3.0-or-later
//! Language packs: what the risk flags look for in one language's code.
//!
//! A pack is a TOML file. It names the files it covers, how the language writes
//! comments, the patterns the engine needs in its own logic (`[roles]`: what
//! defines a test, what an assertion looks like, what defines a function) and
//! plain rules that raise a flag when a pattern matches an added line. It also
//! says how the language writes a function's signature, and which shell commands
//! run its tools' tests, linters, builds and package installs (for
//! [`crate::turn::classify`]) and what they print when they fail, the manifests
//! where its projects declare dependencies, the lockfiles and generated files to
//! skim, its test files and tool configs, what reads as commented-out code,
//! names too common to search callers of, and, for code navigation, how it
//! defines types, constants and modules and which of its words are keywords. The
//! `general` pack covers no source files: it lists what belongs to no language.
//!
//! Patterns only run on the files of their own pack, so a JavaScript test-skip
//! pattern never fires on Rust. Flags that don't depend on the language (secrets,
//! TODO markers in comments, paths, deletions) stay in [`crate::risk`] and run on
//! every file. A file no pack covers gets only those.
//!
//! The built-in packs are compiled in from this directory. Plugins add more
//! ([`crate::plugins`]): a plugin's pack comes before the built-in ones, so it wins
//! the extensions they share, and it replaces a built-in pack of the same name.

use crate::highlight::compile_glob;
use crate::risk::FlagKind;
use fancy_regex::Regex;
use globset::{GlobMatcher, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::sync::LazyLock;

/// The pack format this build reads.
const VERSION: u32 = 1;

const BUILTIN: &[(&str, &str)] = &[
    ("rust", include_str!("rust.toml")),
    ("javascript", include_str!("javascript.toml")),
    ("python", include_str!("python.toml")),
    ("go", include_str!("go.toml")),
    ("java", include_str!("java.toml")),
    ("ruby", include_str!("ruby.toml")),
    ("shell", include_str!("shell.toml")),
    ("css", include_str!("css.toml")),
    ("php", include_str!("php.toml")),
    ("general", include_str!("general.toml")),
];

/// Any of several patterns.
#[derive(Debug, Default)]
pub struct Patterns(Vec<Regex>);

impl Patterns {
    fn compile(sources: &[String], what: &str) -> Result<Patterns, String> {
        sources
            .iter()
            .map(|s| Regex::new(s).map_err(|e| format!("{what}: `{s}`: {e}")))
            .collect::<Result<_, _>>()
            .map(Patterns)
    }

    /// Whether there are no patterns.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any of the patterns matches `s`.
    pub fn hit(&self, s: &str) -> bool {
        self.0.iter().any(|r| r.is_match(s).unwrap_or(false))
    }

    /// The name captured as `n` by the first pattern that matches.
    pub fn capture_n(&self, s: &str) -> Option<String> {
        self.0.iter().find_map(|r| {
            r.captures(s)
                .ok()
                .flatten()
                .and_then(|c| c.name("n").map(|m| m.as_str().to_owned()))
        })
    }
}

/// Any of several path globs, compiled into one automaton.
#[derive(Debug)]
pub struct Globs(GlobSet);

impl Globs {
    fn compile(sources: &[String], what: &str) -> Result<Globs, String> {
        let mut b = GlobSetBuilder::new();
        for s in sources {
            let g = compile_glob(s).map_err(|e| format!("{what}: `{s}`: {e}"))?;
            b.add(g);
        }
        b.build().map(Globs).map_err(|e| format!("{what}: {e}"))
    }

    /// Whether there are no globs.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any of the globs matches `path`.
    pub fn hit(&self, path: &str) -> bool {
        self.0.is_match(path)
    }
}

/// Which part of a line a rule looks at.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum On {
    /// The code, with string literals emptied and comments removed.
    #[default]
    Code,
    /// The comment text only.
    Comment,
    /// The line as written.
    Raw,
}

/// The flags a pack's rules may raise. The others come from the engine.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RuleKind {
    TestSkipped,
    AssertWeakened,
    ErrorSwallowed,
    EscapeHatch,
    Todo,
    Debug,
}

impl RuleKind {
    fn flag(self) -> FlagKind {
        match self {
            RuleKind::TestSkipped => FlagKind::TestSkipped,
            RuleKind::AssertWeakened => FlagKind::AssertWeakened,
            RuleKind::ErrorSwallowed => FlagKind::ErrorSwallowed,
            RuleKind::EscapeHatch => FlagKind::EscapeHatch,
            RuleKind::Todo => FlagKind::Todo,
            RuleKind::Debug => FlagKind::Debug,
        }
    }
}

/// Where a file's test code is, beyond test files (which the engine knows by path).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TestRegion {
    /// From a `#[cfg(test)]` module to the end of the file.
    CfgTestMod,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RolesFile {
    #[serde(default)]
    test_def: Vec<String>,
    #[serde(default)]
    assert: Vec<String>,
    #[serde(default)]
    definition: Vec<String>,
    #[serde(default)]
    method: Vec<String>,
    #[serde(default)]
    swallow_open: Vec<String>,
    #[serde(default)]
    swallow_body: Vec<String>,
    #[serde(default)]
    code_like: Vec<String>,
}

/// What a [`Symbol`] defines, shown next to its name in quick-open's `@symbol`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Struct,
    Enum,
    Trait,
    Interface,
    Class,
    Type,
    Const,
    Module,
    Macro,
}

impl SymbolKind {
    /// The short label quick-open shows.
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Interface => "iface",
            SymbolKind::Class => "class",
            SymbolKind::Type => "type",
            SymbolKind::Const => "const",
            SymbolKind::Module => "mod",
            SymbolKind::Macro => "macro",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SymbolFile {
    kind: SymbolKind,
    pattern: OneOrMany,
}

/// A line that defines something other than a function, its name captured as `n`.
#[derive(Debug)]
pub struct Symbol {
    pub kind: SymbolKind,
    pub patterns: Patterns,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    kind: RuleKind,
    pattern: OneOrMany,
    #[serde(default)]
    on: On,
}

fn yes() -> bool {
    true
}

fn parens() -> String {
    "()".into()
}

fn braces_and_semicolons() -> String {
    "{;".into()
}

/// How a function's signature is written, to tell a changed signature from one a
/// formatter only spread over lines.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureFile {
    /// The brackets around the parameters; empty for a language without them
    /// (`add x y = ...`).
    #[serde(default = "parens")]
    params: String,
    /// What ends the signature, outside its parameters.
    #[serde(default = "braces_and_semicolons")]
    ends: String,
}

impl Default for SignatureFile {
    fn default() -> SignatureFile {
        SignatureFile {
            params: parens(),
            ends: braces_and_semicolons(),
        }
    }
}

/// How a manifest is written, which decides how its dependency lines are found.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ManifestFormat {
    /// A line counts in a table, or a `key = [` array, named by one of the keys:
    /// `[dependencies]`, `[target.'cfg(unix)'.dependencies]`, `dependencies = [`.
    Toml,
    /// A line counts in an object whose key is one of the keys: `"require": {`.
    Json,
    /// A line counts under one of the keys, at any depth, by indentation:
    /// `catalog:` then `  react: ^18`.
    Yaml,
    /// A line counts when it starts with one of the keys (`gem`, `require`), or
    /// inside a block opened by one (`require (` ... `)`). With no keys, every
    /// line that isn't a comment counts.
    Lines,
    /// Every added line counts: the format isn't understood.
    Any,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    file: String,
    format: ManifestFormat,
    #[serde(default)]
    dependencies: Vec<String>,
}

/// A file that declares a project's dependencies.
#[derive(Debug)]
pub struct Manifest {
    /// Its file name, as a glob: `Cargo.toml`, `requirements*.txt`.
    pub file: GlobMatcher,
    pub format: ManifestFormat,
    /// The tables, keys or line starts that hold dependencies.
    pub dependencies: Vec<String>,
}

/// The shell commands of a language's tools, as words: `cargo test`, `pytest`.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CommandsFile {
    #[serde(default)]
    test: Vec<String>,
    #[serde(default)]
    lint: Vec<String>,
    #[serde(default)]
    build: Vec<String>,
    #[serde(default)]
    install: Vec<String>,
    #[serde(default)]
    failure: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackFile {
    version: u32,
    name: String,
    #[serde(default)]
    extensions: Vec<String>,
    #[serde(default)]
    grammars: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    line_comments: Vec<String>,
    #[serde(default)]
    doc_comments: Vec<String>,
    #[serde(default = "yes")]
    use_grammar: bool,
    #[serde(default = "yes")]
    single_quote_strings: bool,
    #[serde(default)]
    raw_strings: bool,
    #[serde(default)]
    test_region: Option<TestRegion>,
    #[serde(default)]
    roles: RolesFile,
    #[serde(default)]
    signature: SignatureFile,
    #[serde(default)]
    commands: CommandsFile,
    #[serde(default, rename = "manifest")]
    manifests: Vec<ManifestFile>,
    #[serde(default)]
    noise: Vec<String>,
    #[serde(default)]
    test_paths: Vec<String>,
    #[serde(default)]
    config: Vec<String>,
    #[serde(default)]
    common_names: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default, rename = "symbol")]
    symbols: Vec<SymbolFile>,
    #[serde(default, rename = "rule")]
    rules: Vec<RuleFile>,
}

/// A rule: a flag to raise when a pattern matches part of an added line.
#[derive(Debug)]
pub struct Rule {
    pub kind: FlagKind,
    pub on: On,
    pub patterns: Patterns,
}

/// What a pack's tools are run as, each command as its lowercase words.
#[derive(Debug, Default)]
pub struct Commands {
    /// Runs tests: `cargo test`, `pytest`, `npm test`.
    pub test: Vec<Vec<String>>,
    /// Checks without running: `cargo clippy`, `ruff`, `phpstan`.
    pub lint: Vec<Vec<String>>,
    /// Compiles: `cargo build`, `tsc`, `go build`.
    pub build: Vec<Vec<String>>,
    /// Installs packages, which runs none of them even when it names a test tool:
    /// `pip install`, `composer require`.
    pub install: Vec<Vec<String>>,
    /// What a failed run prints, to catch a failure a pipe hid from the exit code
    /// (`phpunit | tail`): `FAILURES!`, `test result: FAILED`.
    pub failure: Patterns,
}

/// One language's pack, compiled.
#[derive(Debug)]
pub struct Pack {
    pub name: String,
    /// File extensions it covers, lowercase, without the dot.
    pub extensions: Vec<String>,
    /// Grammar names it covers, for files whose extension says nothing (a script
    /// with a `#!` line).
    pub grammars: Vec<String>,
    /// Paths it doesn't cover although their extension says so (Blade templates
    /// end in `.php`), as globs.
    pub exclude: Globs,
    /// What starts a line comment, for files no grammar covers and for telling
    /// commented-out code apart.
    pub line_comments: Vec<String>,
    /// Line starts of doc comments, which are prose even when they show code.
    pub doc_comments: Vec<String>,
    /// Tell code, strings and comments apart with the file's grammar. Off when the
    /// grammar's idea of a string is too wide (shell scopes every unquoted argument
    /// as one); the pack's own quotes and comment markers are used instead.
    pub use_grammar: bool,
    /// `'...'` is a string (not in Rust, where `'a` is a lifetime).
    pub single_quote_strings: bool,
    /// Rust's `r"..."` and `r#"..."#`.
    pub raw_strings: bool,
    pub test_region: Option<TestRegion>,
    /// A line that defines a test.
    pub test_def: Patterns,
    /// A line that asserts something: fewer of them in a hunk is a weakened test.
    pub assert: Patterns,
    /// A line that defines a function, its name captured as `n`.
    pub definition: Patterns,
    /// A definition of a method: called on something, not by its bare name.
    pub method: Patterns,
    /// An error handler left open (`except:`), and what closes it without doing
    /// anything (`pass`) on the next line of code.
    pub swallow_open: Patterns,
    pub swallow_body: Patterns,
    /// The brackets around a signature's parameters; none when the language
    /// separates them by spaces.
    pub signature_params: Option<(char, char)>,
    /// What ends a signature outside its parameters.
    pub signature_ends: Vec<char>,
    pub commands: Commands,
    /// The files where its projects declare their dependencies.
    pub manifests: Vec<Manifest>,
    /// Files to skim, whatever pack covers them: lockfiles, generated and vendored
    /// code (`**/Cargo.lock`, `**/*.pb.go`), as path globs.
    pub noise: Globs,
    /// Test files, as path globs (`**/*Test.php`, `**/*_test.go`), wherever they
    /// are: their unwraps and prints are fine, and deleting one removes tests.
    pub test_paths: Globs,
    /// The subset of `test_paths` naming test files rather than whole directories
    /// (globs not ending in `/**`).
    test_file_paths: Globs,
    /// Its tools' config files, as path globs (`**/phpstan.neon`, `**/tsconfig*.json`):
    /// loosening them is a quiet way to make checks pass.
    pub config: Globs,
    /// Function names too common to find callers of by grepping for the word
    /// (`__construct`, `new`).
    pub common_names: Vec<String>,
    /// Words of the language, offered last among a hunk's identifiers to look up.
    pub keywords: Vec<String>,
    /// Lines that define types, constants, modules and macros, for quick-open's
    /// `@symbol` and peek; functions are [`Pack::definition`].
    pub symbols: Vec<Symbol>,
    /// After a comment marker: something that reads as code rather than prose.
    pub code_like: Patterns,
    pub rules: Vec<Rule>,
}

/// Read a pack from its TOML text. `origin` names it in errors.
pub fn parse(origin: &str, text: &str) -> Result<Pack, String> {
    let f: PackFile = toml::from_str(text).map_err(|e| format!("{origin}: {e}"))?;
    if f.version != VERSION {
        return Err(format!(
            "{origin}: pack version {} (this approbo reads version {VERSION})",
            f.version
        ));
    }
    let at = |what: &str| format!("{origin}: {what}");
    let r = &f.roles;
    let signature_params = match f.signature.params.chars().collect::<Vec<_>>()[..] {
        [] => None,
        [open, close] => Some((open, close)),
        _ => {
            return Err(at(&format!(
                "signature.params is `{}`: two brackets, or empty",
                f.signature.params
            )));
        }
    };
    let words = |cmds: &[String]| -> Vec<Vec<String>> {
        cmds.iter()
            .map(|c| c.split_whitespace().map(str::to_lowercase).collect())
            .filter(|w: &Vec<String>| !w.is_empty())
            .collect()
    };
    let commands = Commands {
        test: words(&f.commands.test),
        lint: words(&f.commands.lint),
        build: words(&f.commands.build),
        install: words(&f.commands.install),
        failure: Patterns::compile(&f.commands.failure, &at("commands.failure"))?,
    };
    let rules = f
        .rules
        .into_iter()
        .enumerate()
        .map(|(i, rule)| {
            Ok(Rule {
                kind: rule.kind.flag(),
                on: rule.on,
                patterns: Patterns::compile(
                    &rule.pattern.into_vec(),
                    &at(&format!("rule {}", i + 1)),
                )?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let symbols = f
        .symbols
        .into_iter()
        .enumerate()
        .map(|(i, sym)| {
            Ok(Symbol {
                kind: sym.kind,
                patterns: Patterns::compile(
                    &sym.pattern.into_vec(),
                    &at(&format!("symbol {}", i + 1)),
                )?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let manifests = f
        .manifests
        .into_iter()
        .map(|m| {
            let file = compile_glob(&m.file)
                .map_err(|e| format!("{}: `{}`: {e}", at("manifest.file"), m.file))?
                .compile_matcher();
            Ok(Manifest {
                file,
                format: m.format,
                dependencies: m.dependencies,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let test_file_sources: Vec<String> = f
        .test_paths
        .iter()
        .filter(|g| !g.ends_with("/**"))
        .cloned()
        .collect();
    Ok(Pack {
        test_def: Patterns::compile(&r.test_def, &at("roles.test_def"))?,
        assert: Patterns::compile(&r.assert, &at("roles.assert"))?,
        definition: Patterns::compile(&r.definition, &at("roles.definition"))?,
        method: Patterns::compile(&r.method, &at("roles.method"))?,
        swallow_open: Patterns::compile(&r.swallow_open, &at("roles.swallow_open"))?,
        swallow_body: Patterns::compile(&r.swallow_body, &at("roles.swallow_body"))?,
        code_like: Patterns::compile(&r.code_like, &at("roles.code_like"))?,
        name: f.name,
        extensions: f
            .extensions
            .iter()
            .map(|e| e.to_ascii_lowercase())
            .collect(),
        grammars: f.grammars,
        exclude: Globs::compile(&f.exclude, &at("exclude"))?,
        line_comments: f.line_comments,
        doc_comments: f.doc_comments,
        use_grammar: f.use_grammar,
        single_quote_strings: f.single_quote_strings,
        raw_strings: f.raw_strings,
        test_region: f.test_region,
        signature_params,
        signature_ends: f.signature.ends.chars().collect(),
        commands,
        manifests,
        noise: Globs::compile(&f.noise, &at("noise"))?,
        test_paths: Globs::compile(&f.test_paths, &at("test_paths"))?,
        test_file_paths: Globs::compile(&test_file_sources, &at("test_paths"))?,
        config: Globs::compile(&f.config, &at("config"))?,
        common_names: f.common_names,
        keywords: f.keywords,
        symbols,
        rules,
    })
}

/// The packs built into approbo.
pub fn builtin() -> &'static [Pack] {
    static PACKS: LazyLock<Vec<Pack>> = LazyLock::new(|| {
        BUILTIN
            .iter()
            .map(|(name, text)| parse(&format!("built-in pack {name}"), text).expect("valid pack"))
            .collect()
    });
    &PACKS
}

/// Every pack in use: the plugins' packs, then the built-in ones a plugin pack
/// doesn't replace. Two plugin packs of one name: the first plugin's is used.
pub fn all() -> &'static [Pack] {
    static PACKS: LazyLock<Vec<Pack>> = LazyLock::new(|| {
        // Unit tests don't read the config dir of whoever runs them.
        let user = if cfg!(test) {
            crate::plugins::Plugins::default()
        } else {
            crate::plugins::load(&crate::plugins::dir())
        };
        merge(user.plugins.into_iter().flat_map(|p| p.packs).collect())
    });
    &PACKS
}

/// `user` packs, then the built-in ones none of them is named after.
fn merge(user: Vec<Pack>) -> Vec<Pack> {
    let mut packs: Vec<Pack> = Vec::new();
    for p in user {
        if !packs.iter().any(|q| q.name == p.name) {
            packs.push(p);
        }
    }
    let builtin = BUILTIN
        .iter()
        .filter(|(name, _)| !packs.iter().any(|q| q.name == *name))
        .map(|(name, text)| parse(&format!("built-in pack {name}"), text).expect("valid pack"))
        .collect::<Vec<_>>();
    packs.extend(builtin);
    packs
}

/// The manifest a file is, by its name, from any pack: `Cargo.toml` is one
/// wherever it is, and whichever pack covers `.toml` files.
pub fn manifest_for(path: &str) -> Option<&'static Manifest> {
    let name = path.rsplit('/').next().unwrap_or(path);
    all()
        .iter()
        .flat_map(|p| &p.manifests)
        .find(|m| m.file.is_match(name))
}

/// Whether a glob of some pack's list matches `path`. Path conventions apply
/// whatever pack covers the file: a `*_test.go` glob only ever matches Go files.
fn any_glob(path: &str, list: impl Fn(&Pack) -> &Globs) -> bool {
    all().iter().any(|p| list(p).hit(path))
}

/// Whether `path` is noise by some pack: a lockfile, generated or vendored code.
pub fn is_noise(path: &str) -> bool {
    any_glob(path, |p| &p.noise)
}

/// Whether `path` is a test file by some pack's conventions.
pub fn is_test_path(path: &str) -> bool {
    any_glob(path, |p| &p.test_paths)
}

/// Whether `path` holds tests: a test file by a pack's naming (`*_test.go`), or
/// a source file of some pack in a test directory (`tests/a.rs`), leaving out
/// the fixtures and docs in those directories (`tests/fixtures/a.json`).
pub fn holds_tests(path: &str, grammar: Option<&str>) -> bool {
    let named = any_glob(path, |p| &p.test_file_paths);
    named || (is_test_path(path) && for_file(path, grammar).is_some())
}

/// Whether `path` is a CI file or a tool's config by some pack.
pub fn is_config(path: &str) -> bool {
    any_glob(path, |p| &p.config)
}

/// Whether `name` is too common a function name to search callers of, by `pack`
/// or the general pack.
pub fn is_common_name(pack: &Pack, name: &str) -> bool {
    std::iter::once(pack)
        .chain(all().iter().filter(|p| p.name == "general"))
        .any(|p| p.common_names.iter().any(|n| n == name))
}

/// The packs that read a file `pack` covers: that pack, or every pack when none
/// covers it.
fn readers(pack: Option<&'static Pack>) -> impl Iterator<Item = &'static Pack> {
    let all = all();
    let one = pack.map(std::slice::from_ref);
    one.unwrap_or(all).iter()
}

/// Whether `word` is a keyword in a file `pack` covers, by that pack or the
/// general pack; in a file no pack covers, by any pack.
pub fn is_keyword(pack: Option<&'static Pack>, word: &str) -> bool {
    let general = all().iter().filter(|p| p.name == "general");
    readers(pack)
        .chain(general)
        .any(|p| p.keywords.iter().any(|k| k == word))
}

/// The name a line defines and what it is (`"fn"`, `"struct"`, ...), by the
/// pack that covers its file; in a file no pack covers, by any pack's patterns.
pub fn definition_in(pack: Option<&'static Pack>, line: &str) -> Option<(String, &'static str)> {
    readers(pack).find_map(|p| {
        p.definition.capture_n(line).map(|n| (n, "fn")).or_else(|| {
            p.symbols
                .iter()
                .find_map(|s| s.patterns.capture_n(line).map(|n| (n, s.kind.label())))
        })
    })
}

/// Normalize CRLF and drop Jest/Mocha passing-test lines (`✓ ...`) without
/// allocating when neither is present.
fn clean_failure_output(output: &str) -> std::borrow::Cow<'_, str> {
    let needs_clean = output.contains('\r')
        || output
            .lines()
            .any(|l| l.trim_start().starts_with(['✓', '✔', '√']));
    if !needs_clean {
        return std::borrow::Cow::Borrowed(output);
    }
    let mut cleaned = String::with_capacity(output.len());
    let mut first = true;
    for line in output.lines() {
        if line.trim_start().starts_with(['✓', '✔', '√']) {
            continue;
        }
        if !first {
            cleaned.push('\n');
        }
        first = false;
        cleaned.push_str(line);
    }
    std::borrow::Cow::Owned(cleaned)
}

/// Whether a check's output shows a failure, by the patterns of any pack's tools.
pub fn shows_failure(output: &str) -> bool {
    let output = clean_failure_output(output);
    all().iter().any(|p| p.commands.failure.hit(&output))
}

fn for_file_in<'a>(packs: &'a [Pack], path: &str, grammar: Option<&str>) -> Option<&'a Pack> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    };
    packs
        .iter()
        .find(|p| !ext.is_empty() && p.extensions.contains(&ext) && !p.exclude.hit(path))
        .or_else(|| {
            let g = grammar?;
            packs
                .iter()
                .find(|p| p.grammars.iter().any(|x| x == g) && !p.exclude.hit(path))
        })
}

/// The pack for the file at `path`: by its extension, else by the grammar it was
/// given; none when the pack excludes the path.
pub fn for_file(path: &str, grammar: Option<&str>) -> Option<&'static Pack> {
    for_file_in(all(), path, grammar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_failures_in_windows_output() {
        let out = "In deploy.sh line 3:\nrm -rf $dir\n";
        assert!(shows_failure(out));
        assert!(shows_failure(&out.replace('\n', "\r\n")));
        assert!(!shows_failure("all good\r\n"));
    }

    #[test]
    fn builtin_packs_load_and_claim_distinct_files() {
        let packs = builtin();
        assert_eq!(packs.len(), BUILTIN.len());
        let mut seen = std::collections::HashMap::new();
        for p in packs {
            for e in &p.extensions {
                if let Some(other) = seen.insert(e.clone(), p.name.clone()) {
                    panic!("`.{e}` is claimed by both {other} and {}", p.name);
                }
            }
        }
        let name = |path: &str, g: Option<&str>| for_file(path, g).map(|p| p.name.as_str());
        assert_eq!(name("src/A.RS", None), Some("rust"));
        assert_eq!(name("web/App.tsx", None), Some("javascript"));
        assert_eq!(name("bin/run", Some("python")), Some("python"));
        assert_eq!(name("app/Models/User.php", None), Some("php"));
        assert_eq!(name("lib/a.ex", None), None);
        assert_eq!(name(".bashrc", None), None);
        assert_eq!(name("resources/views/home.blade.php", Some("php")), None);
    }

    /// `include_str!` needs each path written out, so a pack file has to be listed
    /// in `BUILTIN` by hand; this catches one that was added but not listed.
    #[test]
    fn every_pack_file_is_built_in() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/packs");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                (p.extension()? == "toml")
                    .then(|| p.file_stem().unwrap().to_string_lossy().into_owned())
            })
            .collect();
        files.sort();
        let mut listed: Vec<String> = BUILTIN.iter().map(|(n, _)| (*n).to_owned()).collect();
        listed.sort();
        assert_eq!(files, listed, "src/packs/*.toml and BUILTIN differ");
        for p in builtin() {
            assert!(
                BUILTIN.iter().any(|(n, _)| *n == p.name),
                "pack file names `{}`",
                p.name
            );
        }
    }

    #[test]
    fn plugin_packs_come_first_and_replace_built_in_ones() {
        let pack = |t: &str| parse("p", t).unwrap();
        let packs = merge(vec![
            pack("version = 1\nname = \"elixir\"\nextensions = [\"ex\", \"rs\"]\n"),
            pack("version = 1\nname = \"python\"\nextensions = [\"py\"]\n"),
            pack("version = 1\nname = \"elixir\"\nextensions = [\"exs\"]\n"),
        ]);
        let names: Vec<_> = packs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.iter().filter(|n| **n == "elixir").count(), 1);
        assert_eq!(names.iter().filter(|n| **n == "python").count(), 1);
        assert_eq!(packs.len(), BUILTIN.len() + 1);
        let first_for = |ext: &str| {
            packs
                .iter()
                .find(|p| p.extensions.iter().any(|e| e == ext))
                .map(|p| p.name.as_str())
        };
        assert_eq!(first_for("rs"), Some("elixir"));
        assert_eq!(first_for("exs"), None);
        // The plugin's python pack, which has no roles, replaced the built-in one.
        let python = packs.iter().find(|p| p.name == "python").unwrap();
        assert!(python.test_def.is_empty());
    }

    #[test]
    fn bad_packs_are_refused_with_a_reason() {
        let err = |t: &str| parse("p", t).unwrap_err();
        assert!(err("version = 2\nname = \"x\"\n").contains("version 2"));
        assert!(
            err("version = 1\nname = \"x\"\n[[rule]]\nkind = \"secret\"\npattern = \"a\"\n")
                .contains("p:")
        );
        assert!(
            err("version = 1\nname = \"x\"\n[[rule]]\nkind = \"debug\"\npattern = \"(\"\n")
                .contains("rule 1")
        );
        assert!(err("version = 1\nname = \"x\"\nlanguage = \"y\"\n").contains("unknown field"));
        let p = parse(
            "p",
            "version = 1\nname = \"x\"\n[[rule]]\nkind = \"debug\"\npattern = [\"a\", \"b\"]\non = \"raw\"\n",
        )
        .unwrap();
        assert_eq!(p.rules[0].on, On::Raw);
        assert!(p.rules[0].patterns.hit("xb"));
    }

    #[test]
    fn for_file_applies_exclude_before_grammar_fallback() {
        let primary = parse(
            "primary",
            "version = 1\nname = \"php\"\nextensions = [\"php\"]\nexclude = [\"**/*.blade.php\"]\n",
        )
        .unwrap();
        let fallback = parse(
            "fallback",
            "version = 1\nname = \"blade\"\ngrammars = [\"blade\"]\n",
        )
        .unwrap();
        let packs = [primary, fallback];
        assert_eq!(
            for_file_in(&packs, "views/home.blade.php", Some("blade")).map(|p| p.name.as_str()),
            Some("blade")
        );
        assert_eq!(
            for_file_in(&packs, "app/User.php", Some("blade")).map(|p| p.name.as_str()),
            Some("php")
        );
    }

    #[test]
    fn shows_failure_avoids_allocating_plain_output() {
        assert!(matches!(
            clean_failure_output("plain output\nall good\n"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(
            clean_failure_output("✓ ok\r\nerror[E0001]: bad\r\n"),
            "error[E0001]: bad"
        );
        assert_eq!(clean_failure_output("\n✓ ok\nFAIL\n"), "\nFAIL");
    }

    #[test]
    fn generic_and_extern_definitions_match() {
        let js = for_file("a.ts", None).unwrap();
        assert_eq!(
            js.definition
                .capture_n("function id<T>(x: T): T {")
                .as_deref(),
            Some("id")
        );
        assert_eq!(
            js.definition
                .capture_n(
                    "export async function $fetch<T extends Map<string, number>>(u: string) {"
                )
                .as_deref(),
            Some("$fetch")
        );

        let go = for_file("a.go", None).unwrap();
        assert_eq!(
            go.definition
                .capture_n("func Map[T any, U any](s []T) []U {")
                .as_deref(),
            Some("Map")
        );
        assert_eq!(
            go.definition
                .capture_n("func Copy[S ~[]E, E any](s S) S {")
                .as_deref(),
            Some("Copy")
        );

        let py = for_file("a.py", None).unwrap();
        assert_eq!(
            py.definition
                .capture_n("def first[T](items: list[T]) -> T:")
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            py.definition
                .capture_n("async def fetch[T: list[int]](url: str):")
                .as_deref(),
            Some("fetch")
        );

        let rs = for_file("a.rs", None).unwrap();
        assert_eq!(
            rs.definition.capture_n("extern fn foo() {}").as_deref(),
            Some("foo")
        );
        assert_eq!(
            rs.definition
                .capture_n("pub unsafe extern fn bar() {}")
                .as_deref(),
            Some("bar")
        );
        assert_eq!(
            rs.definition
                .capture_n("extern \"C\" fn baz() {}")
                .as_deref(),
            Some("baz")
        );
    }

    #[test]
    fn go_pack_has_swallow_open_and_body_for_multiline_err_check() {
        let go = for_file("a.go", None).unwrap();
        assert!(go.swallow_open.hit("if err != nil {"));
        assert!(go.swallow_open.hit("if err := doWork(); err != nil {"));
        assert!(go.swallow_body.hit("}"));
    }
}
