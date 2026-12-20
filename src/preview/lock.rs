// SPDX-License-Identifier: GPL-3.0-or-later
//! What a lockfile change does to the dependencies: which packages were added,
//! removed or moved to another version, and which package sources (registries,
//! git repositories) are new. Both interfaces show it above the lockfile's
//! folded hunks, and [`crate::risk`] flags major updates and new sources: an
//! agent quietly pulling a package from somewhere new is worth a look.
//!
//! Reads Cargo.lock, uv.lock, poetry.lock, package-lock.json (and
//! npm-shrinkwrap.json), yarn.lock (classic and Berry) and go.sum.

use std::collections::{BTreeMap, BTreeSet};

/// One locked package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pkg {
    pub name: String,
    pub version: String,
    /// Where it comes from, when that isn't the ecosystem's default registry or
    /// a path in the project: `git+https://github.com/o/r`, a registry's URL.
    pub source: Option<String>,
}

/// A package that moved to another version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bump {
    pub name: String,
    pub from: String,
    pub to: String,
    /// The major version changed (or the minor one, below 1.0), which is where
    /// semver allows breaking changes.
    pub major: bool,
    /// The new version is older.
    pub down: bool,
}

/// How the dependencies changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Name and version.
    pub added: Vec<(String, String)>,
    pub removed: Vec<(String, String)>,
    pub bumped: Vec<Bump>,
    /// Sources no package used before, each with the packages that use it now.
    pub new_sources: Vec<(String, Vec<String>)>,
}

impl Diff {
    pub fn majors(&self) -> impl Iterator<Item = &Bump> {
        self.bumped.iter().filter(|b| b.major)
    }

    /// One line: `3 added, 1 removed, 2 updated (1 major)`.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(format!("{} added", self.added.len()));
        }
        if !self.removed.is_empty() {
            parts.push(format!("{} removed", self.removed.len()));
        }
        if !self.bumped.is_empty() {
            let majors = self.majors().count();
            let downs = self.bumped.iter().filter(|b| b.down).count();
            let mut extra = Vec::new();
            if majors > 0 {
                extra.push(format!("{majors} major"));
            }
            if downs > 0 {
                extra.push(format!("{downs} down"));
            }
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!(" ({})", extra.join(", "))
            };
            parts.push(format!("{} updated{extra}", self.bumped.len()));
        }
        if parts.is_empty() {
            return "no package changed".into();
        }
        let n = self.new_sources.len();
        let sources = match n {
            0 => String::new(),
            1 => ", from 1 new source".into(),
            _ => format!(", from {n} new sources"),
        };
        format!("{}{sources}", parts.join(", "))
    }

    /// Every change as a line, sources first, then updates, additions and
    /// removals: `+ serde 1.0.200`, `- log 0.4.1`, `↑ rand 0.8.5 -> 0.9.0 (major)`.
    pub fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        for (s, pkgs) in &self.new_sources {
            out.push(Line {
                mark: Mark::Source,
                text: format!("new source {s}: {}", pkgs.join(", ")),
            });
        }
        let mut bumps: Vec<&Bump> = self.bumped.iter().collect();
        bumps.sort_by_key(|b| !b.major);
        for b in bumps {
            let how = match (b.major, b.down) {
                (true, true) => " (major, down)",
                (true, false) => " (major)",
                (false, true) => " (down)",
                (false, false) => "",
            };
            out.push(Line {
                mark: if b.major { Mark::Major } else { Mark::Bump },
                text: format!("{} {} -> {}{how}", b.name, b.from, b.to),
            });
        }
        for (n, v) in &self.added {
            out.push(Line {
                mark: Mark::Added,
                text: format!("{n} {v}"),
            });
        }
        for (n, v) in &self.removed {
            out.push(Line {
                mark: Mark::Removed,
                text: format!("{n} {v}"),
            });
        }
        out
    }
}

/// One change, for a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Source,
    Major,
    Bump,
    Added,
    Removed,
}

impl Mark {
    /// Its sign in a list.
    pub fn sign(self) -> &'static str {
        match self {
            Mark::Source => "!",
            Mark::Major | Mark::Bump => "↑",
            Mark::Added => "+",
            Mark::Removed => "-",
        }
    }
}

/// The lockfile formats, by file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Cargo,
    Uv,
    Poetry,
    Npm,
    Yarn,
    GoSum,
}

fn format(path: &str) -> Option<Format> {
    Some(match path.rsplit('/').next()? {
        "Cargo.lock" => Format::Cargo,
        "uv.lock" => Format::Uv,
        "poetry.lock" => Format::Poetry,
        "package-lock.json" | "npm-shrinkwrap.json" => Format::Npm,
        "yarn.lock" => Format::Yarn,
        "go.sum" => Format::GoSum,
        _ => return None,
    })
}

/// Whether `path` is a lockfile this module reads.
pub fn is_lockfile(path: &str) -> bool {
    format(path).is_some()
}

/// How the dependencies changed between the two versions of lockfile `path`.
/// `None` when it isn't a lockfile this reads, or a side that exists doesn't
/// parse.
pub fn diff(path: &str, old: &[u8], new: &[u8]) -> Option<Diff> {
    let f = format(path)?;
    let read = |b: &[u8]| -> Option<Vec<Pkg>> {
        if b.is_empty() {
            return Some(Vec::new());
        }
        read(f, std::str::from_utf8(b).ok()?)
    };
    Some(compare(&read(old)?, &read(new)?))
}

/// The packages in a lockfile's text.
fn read(f: Format, text: &str) -> Option<Vec<Pkg>> {
    match f {
        Format::Cargo | Format::Uv | Format::Poetry => toml_packages(f, text),
        Format::Npm => npm(text),
        Format::Yarn => Some(yarn(text)),
        Format::GoSum => Some(go_sum(text)),
    }
}

/// `git+https://github.com/o/r?rev=x#sha` without what pins it to a commit.
fn strip(url: &str) -> String {
    url.split(['#', '?']).next().unwrap_or(url).to_owned()
}

/// Sources everyone uses, which don't count as new.
const DEFAULT_SOURCES: &[&str] = &[
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
    "registry+https://pypi.org/simple",
    "https://registry.npmjs.org",
    "https://registry.yarnpkg.com",
];

fn toml_packages(f: Format, text: &str) -> Option<Vec<Pkg>> {
    let doc: toml::Table = text.parse().ok()?;
    let pkgs = doc.get("package").and_then(|p| p.as_array())?;
    let mut out = Vec::new();
    for p in pkgs {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        let (Some(name), Some(version)) = (s("name"), s("version")) else {
            continue;
        };
        let source = match f {
            Format::Cargo => s("source").map(|s| strip(&s)),
            Format::Uv => p.get("source").and_then(|t| {
                let t = t.as_table()?;
                ["registry", "git", "url"].iter().find_map(|k| {
                    let v = t.get(*k)?.as_str()?;
                    Some(format!("{k}+{}", strip(v)))
                })
            }),
            _ => p.get("source").and_then(|t| {
                let kind = t.get("type")?.as_str()?;
                let url = t.get("url")?.as_str()?;
                matches!(kind, "git" | "legacy" | "url").then(|| format!("{kind}+{}", strip(url)))
            }),
        };
        out.push(Pkg {
            name,
            version,
            source,
        });
    }
    Some(out)
}

/// Where an npm or yarn tarball comes from: its scheme and host, or the git
/// repository. Paths in the project are no source.
fn tarball_source(resolved: &str) -> Option<String> {
    let r = resolved.trim();
    if r.starts_with("file:") || r.starts_with("link:") || r.is_empty() {
        return None;
    }
    if r.starts_with("git") || r.starts_with("github:") {
        return Some(strip(r));
    }
    let (scheme, rest) = r.split_once("://")?;
    let host = rest.split('/').next()?;
    Some(format!("{scheme}://{host}"))
}

fn npm(text: &str) -> Option<Vec<Pkg>> {
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut out = Vec::new();
    if let Some(pkgs) = doc.get("packages").and_then(|p| p.as_object()) {
        for (key, p) in pkgs {
            let Some(at) = key.rfind("node_modules/") else {
                // The project itself.
                continue;
            };
            if p.get("link").and_then(serde_json::Value::as_bool) == Some(true) {
                continue;
            }
            let Some(version) = p.get("version").and_then(|v| v.as_str()) else {
                continue;
            };
            out.push(Pkg {
                name: key[at + "node_modules/".len()..].to_owned(),
                version: version.to_owned(),
                source: p
                    .get("resolved")
                    .and_then(|r| r.as_str())
                    .and_then(tarball_source),
            });
        }
        return Some(out);
    }
    // lockfileVersion 1: nested `dependencies`.
    fn walk(deps: &serde_json::Map<String, serde_json::Value>, out: &mut Vec<Pkg>) {
        for (name, d) in deps {
            if let Some(version) = d.get("version").and_then(|v| v.as_str()) {
                out.push(Pkg {
                    name: name.clone(),
                    version: version.to_owned(),
                    source: d
                        .get("resolved")
                        .and_then(|r| r.as_str())
                        .and_then(tarball_source),
                });
            }
            if let Some(inner) = d.get("dependencies").and_then(|d| d.as_object()) {
                walk(inner, out);
            }
        }
    }
    walk(doc.get("dependencies")?.as_object()?, &mut out);
    Some(out)
}

/// yarn.lock, classic (`version "1.2.3"`) or Berry (`version: 1.2.3`).
fn yarn(text: &str) -> Vec<Pkg> {
    let mut out = Vec::new();
    let mut cur: Option<Pkg> = None;
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') {
            out.extend(cur.take().filter(|p| !p.version.is_empty()));
            let Some(head) = line.strip_suffix(':') else {
                continue;
            };
            let first = head.split(", ").next().unwrap_or(head).trim_matches('"');
            if first.is_empty() || first == "__metadata" {
                continue;
            }
            // The name runs to the `@` before the range; scoped names start with one.
            let name = match first[1..].find('@') {
                Some(i) => &first[..i + 1],
                None => first,
            };
            cur = Some(Pkg {
                name: name.to_owned(),
                version: String::new(),
                source: None,
            });
            continue;
        }
        let Some(p) = &mut cur else { continue };
        let t = line.trim();
        let value = |key: &str| {
            let rest = t.strip_prefix(key)?;
            let rest = rest.strip_prefix(':').unwrap_or(rest);
            rest.starts_with(' ')
                .then(|| rest.trim().trim_matches('"').to_owned())
        };
        if let Some(v) = value("version") {
            p.version = v;
        } else if let Some(r) = value("resolved") {
            p.source = tarball_source(&r);
        } else if let Some(r) = value("resolution").filter(|r| !r.is_empty()) {
            // `name@npm:1.2.3` is the registry; other protocols are a source.
            let spec = &r[r[1..].find('@').map_or(0, |i| i + 2)..];
            if !spec.starts_with("npm:") && !spec.starts_with("workspace:") {
                p.source = tarball_source(spec).or_else(|| Some(strip(spec)));
            }
        }
    }
    out.extend(cur.filter(|p| !p.version.is_empty()));
    out
}

fn go_sum(text: &str) -> Vec<Pkg> {
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(m), Some(v)) = (it.next(), it.next()) else {
            continue;
        };
        seen.insert((m.to_owned(), v.trim_end_matches("/go.mod").to_owned()));
    }
    seen.into_iter()
        .map(|(name, version)| Pkg {
            name,
            version,
            source: None,
        })
        .collect()
}

/// What changed from `old` to `new`.
fn compare(old: &[Pkg], new: &[Pkg]) -> Diff {
    let by_name = |pkgs: &[Pkg]| {
        let mut m: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for p in pkgs {
            m.entry(p.name.clone())
                .or_default()
                .insert(p.version.clone());
        }
        m
    };
    let (o, n) = (by_name(old), by_name(new));
    let mut d = Diff::default();
    let names: BTreeSet<&String> = o.keys().chain(n.keys()).collect();
    let empty = BTreeSet::new();
    for name in names {
        let (ov, nv) = (o.get(name).unwrap_or(&empty), n.get(name).unwrap_or(&empty));
        let gone: Vec<&String> = ov.difference(nv).collect();
        let came: Vec<&String> = nv.difference(ov).collect();
        if let ([from], [to]) = (&gone[..], &came[..]) {
            d.bumped.push(Bump {
                name: name.clone(),
                from: (*from).clone(),
                to: (*to).clone(),
                major: is_major(from, to),
                down: newer(from, to),
            });
            continue;
        }
        d.removed
            .extend(gone.into_iter().map(|v| (name.clone(), v.clone())));
        d.added
            .extend(came.into_iter().map(|v| (name.clone(), v.clone())));
    }
    let had: BTreeSet<&str> = old.iter().filter_map(|p| p.source.as_deref()).collect();
    let mut fresh: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for p in new {
        if let Some(s) = p.source.as_deref()
            && !had.contains(s)
            && !DEFAULT_SOURCES.contains(&s)
        {
            fresh.entry(s).or_default().insert(&p.name);
        }
    }
    d.new_sources = fresh
        .into_iter()
        .map(|(s, names)| (s.to_owned(), names.into_iter().map(str::to_owned).collect()))
        .collect();
    d
}

/// The numbers a version starts with: `v1.2.3-rc1` is `[1, 2, 3]`.
fn numbers(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split(['.', '-', '+'])
        .map_while(|p| p.parse().ok())
        .collect()
}

/// Whether `from` to `to` crosses a semver-breaking line: the first number that
/// isn't zero (0.3 to 0.4 is major; 1.2 to 1.3 isn't).
fn is_major(from: &str, to: &str) -> bool {
    let (a, b) = (numbers(from), numbers(to));
    for i in 0..a.len().min(b.len()).min(3) {
        if a[i] != b[i] {
            return true;
        }
        if a[i] != 0 {
            return false;
        }
    }
    false
}

/// Whether `from` is a newer version than `to`.
fn newer(from: &str, to: &str) -> bool {
    numbers(from) > numbers(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[(String, String)]) -> Vec<String> {
        v.iter().map(|(n, v)| format!("{n} {v}")).collect()
    }

    #[test]
    fn cargo_lock_changes_and_new_git_sources() {
        let old = r#"
version = 4
[[package]]
name = "app"
version = "0.1.0"
[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "rand"
version = "0.8.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "log"
version = "0.4.20"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
        let new = r#"
version = 4
[[package]]
name = "app"
version = "0.1.0"
[[package]]
name = "serde"
version = "1.0.210"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "rand"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "left-pad"
version = "0.1.0"
source = "git+https://github.com/someone/left-pad?branch=main#0123abcd"
"#;
        let d = diff("Cargo.lock", old.as_bytes(), new.as_bytes()).unwrap();
        assert_eq!(names(&d.added), ["left-pad 0.1.0"]);
        assert_eq!(names(&d.removed), ["log 0.4.20"]);
        let bumps: Vec<_> = d
            .bumped
            .iter()
            .map(|b| (b.name.as_str(), b.major))
            .collect();
        assert_eq!(bumps, [("rand", true), ("serde", false)]);
        assert_eq!(
            d.new_sources,
            [(
                "git+https://github.com/someone/left-pad".to_owned(),
                vec!["left-pad".to_owned()]
            )]
        );
        assert_eq!(
            d.summary(),
            "1 added, 1 removed, 2 updated (1 major), from 1 new source"
        );
        assert_eq!(d.lines()[0].mark, Mark::Source);
        assert_eq!(d.lines()[1].text, "rand 0.8.5 -> 0.9.0 (major)");
    }

    #[test]
    fn a_new_lockfile_on_the_default_registry_has_no_new_source() {
        let new = "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
        let d = diff("Cargo.lock", b"", new.as_bytes()).unwrap();
        assert_eq!(names(&d.added), ["serde 1.0.0"]);
        assert!(d.new_sources.is_empty());
        assert!(diff("Cargo.lock", b"", b"not toml [[").is_none());
        assert!(diff("src/main.rs", b"", b"").is_none());
    }

    #[test]
    fn uv_and_poetry_sources() {
        let uv = r#"
[[package]]
name = "requests"
version = "2.32.0"
source = { registry = "https://pypi.org/simple" }
[[package]]
name = "internal"
version = "1.0.0"
source = { registry = "https://pypi.example.com/simple" }
[[package]]
name = "proj"
version = "0.1.0"
source = { editable = "." }
"#;
        let d = diff("uv.lock", b"", uv.as_bytes()).unwrap();
        assert_eq!(d.added.len(), 3);
        assert_eq!(
            d.new_sources[0].0,
            "registry+https://pypi.example.com/simple"
        );
        let poetry = r#"
[[package]]
name = "tool"
version = "1.0"
[package.source]
type = "git"
url = "https://github.com/x/tool.git"
reference = "main"
"#;
        let d = diff("poetry.lock", b"", poetry.as_bytes()).unwrap();
        assert_eq!(d.new_sources[0].0, "git+https://github.com/x/tool.git");
    }

    #[test]
    fn npm_lockfiles_v1_and_v3() {
        let v3 = r#"{"lockfileVersion":3,"packages":{
            "":{"name":"app"},
            "node_modules/react":{"version":"18.3.1","resolved":"https://registry.npmjs.org/react/-/react-18.3.1.tgz"},
            "node_modules/a/node_modules/@scope/b":{"version":"2.0.0","resolved":"https://npm.evil.example/b.tgz"},
            "node_modules/local":{"link":true}}}"#;
        let v1 = r#"{"lockfileVersion":1,"dependencies":{
            "react":{"version":"17.0.2","resolved":"https://registry.npmjs.org/react/-/react-17.0.2.tgz",
              "dependencies":{"loose":{"version":"1.0.0"}}}}}"#;
        let d = diff("web/package-lock.json", v1.as_bytes(), v3.as_bytes()).unwrap();
        assert_eq!(names(&d.added), ["@scope/b 2.0.0"]);
        assert_eq!(names(&d.removed), ["loose 1.0.0"]);
        assert!(d.bumped[0].major && d.bumped[0].name == "react");
        assert_eq!(d.new_sources[0].0, "https://npm.evil.example");
    }

    #[test]
    fn yarn_classic_and_berry() {
        let classic = r#"# yarn lockfile v1

"@babel/core@^7.0.0", "@babel/core@^7.1.0":
  version "7.24.0"
  resolved "https://registry.yarnpkg.com/@babel/core/-/core-7.24.0.tgz#abc"

lodash@^4.17.0:
  version "4.17.21"
  resolved "https://registry.yarnpkg.com/lodash/-/lodash-4.17.21.tgz"
"#;
        let berry = r#"__metadata:
  version: 8

"@babel/core@npm:^7.0.0":
  version: 7.25.0
  resolution: "@babel/core@npm:7.25.0"

"fork@github:me/fork":
  version: 1.0.0
  resolution: "fork@https://github.com/me/fork.git#commit=abc"
"#;
        let d = diff("yarn.lock", classic.as_bytes(), berry.as_bytes()).unwrap();
        assert_eq!(names(&d.added), ["fork 1.0.0"]);
        assert_eq!(names(&d.removed), ["lodash 4.17.21"]);
        assert_eq!(d.bumped[0].name, "@babel/core");
        assert_eq!(d.new_sources[0].0, "https://github.com");
    }

    #[test]
    fn go_sum_versions() {
        let old = "golang.org/x/net v0.20.0 h1:a=\ngolang.org/x/net v0.20.0/go.mod h1:b=\n";
        let new = "golang.org/x/net v0.21.0 h1:c=\ngolang.org/x/net v0.21.0/go.mod h1:d=\n";
        let d = diff("go.sum", old.as_bytes(), new.as_bytes()).unwrap();
        assert_eq!(d.bumped.len(), 1);
        assert!(d.bumped[0].major, "0.20 to 0.21 can break");
        assert_eq!(d.summary(), "1 updated (1 major)");
    }

    #[test]
    fn majors_and_downgrades() {
        assert!(is_major("1.2.3", "2.0.0"));
        assert!(!is_major("1.2.3", "1.9.0"));
        assert!(is_major("0.3.1", "0.4.0"));
        assert!(!is_major("0.3.1", "0.3.9"));
        assert!(is_major("0.0.1", "0.0.2"));
        assert!(is_major("v1.9.0", "v2.0.0"));
        assert!(newer("2.0.0", "1.9.9"));
        assert!(!newer("1.0.0", "1.0.1"));
    }
}
