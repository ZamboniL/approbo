// SPDX-License-Identifier: GPL-3.0-or-later
//! Plugins: what the user adds to approbo without rebuilding it.
//!
//! A plugin is a folder of the config dir's `plugins/` with a `plugin.toml` that
//! names it and lists what it contributes:
//!
//!   plugins/
//!     elixir/
//!       plugin.toml       version, name, description, packs, agents
//!       packs/elixir.toml a language pack (see [`crate::packs`])
//!       agents/my.toml    an agent pack (see [`crate::agents`])
//!
//! Each kind of contribution gets its own key in `plugin.toml`, so new kinds can
//! be added without changing the ones there are. A plugin that fails to load is
//! skipped with a warning, never an error: `approbo plugins` shows the warnings.

use crate::agents::{self, Agent};
use crate::packs::{self, Pack};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// The `plugin.toml` format this build reads.
const VERSION: u32 = 1;

/// The file that makes a folder a plugin.
pub const MANIFEST: &str = "plugin.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    version: u32,
    name: String,
    #[serde(default)]
    description: String,
    /// Pack files, relative to the plugin's folder. Unset: every `packs/*.toml`.
    #[serde(default)]
    packs: Option<Vec<String>>,
    /// Agent pack files, relative to the plugin's folder. Unset: every `agents/*.toml`.
    #[serde(default)]
    agents: Option<Vec<String>>,
}

/// A plugin that loaded, with what it contributes.
#[derive(Debug)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    pub packs: Vec<Pack>,
    pub agents: Vec<Agent>,
}

/// The plugins of a config dir, and what went wrong reading them.
#[derive(Debug, Default)]
pub struct Plugins {
    pub plugins: Vec<Plugin>,
    pub warnings: Vec<String>,
}

/// `<config dir>/plugins`.
pub fn dir() -> PathBuf {
    crate::highlight::config_dir().join("plugins")
}

/// Read every plugin in `dir`, in folder name order. A missing `dir` has none.
pub fn load(dir: &Path) -> Plugins {
    let mut out = Plugins::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut symlinks: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            symlinks.push(entry.path());
        } else if ft.is_dir() {
            folders.push(entry.path());
        }
    }
    symlinks.sort();
    for s in symlinks {
        out.warnings.push(format!(
            "{}: symlinked plugin directory, skipped",
            s.display()
        ));
    }
    folders.sort();
    for folder in folders {
        let manifest = folder.join(MANIFEST);
        let Ok(meta) = std::fs::symlink_metadata(&manifest) else {
            out.warnings
                .push(format!("{}: no {MANIFEST}, skipped", folder.display()));
            continue;
        };
        if meta.file_type().is_dir() {
            out.warnings
                .push(format!("{}: no {MANIFEST}, skipped", folder.display()));
            continue;
        }
        match load_one(&folder, &manifest) {
            Ok(p) => {
                if out.plugins.iter().any(|q| q.name == p.name) {
                    out.warnings.push(format!(
                        "{}: another plugin is named `{}`, skipped",
                        folder.display(),
                        p.name
                    ));
                } else {
                    out.plugins.push(p);
                }
            }
            Err(e) => out.warnings.push(e),
        }
    }
    out
}

fn load_one(folder: &Path, manifest: &Path) -> Result<Plugin, String> {
    let shown = manifest.display();
    let canon_folder =
        std::fs::canonicalize(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let canon_manifest = resolve_within_folder(manifest, &canon_folder)?;
    let text = std::fs::read_to_string(&canon_manifest).map_err(|e| format!("{shown}: {e}"))?;
    let m: ManifestFile = toml::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
    if m.version != VERSION {
        return Err(format!(
            "{shown}: plugin version {} (this approbo reads version {VERSION})",
            m.version
        ));
    }
    if m.name.trim().is_empty() {
        return Err(format!("{shown}: plugin name cannot be empty"));
    }
    let files = collect_toml(folder, &canon_folder, m.packs.as_deref(), "packs")?;
    let mut packs = Vec::new();
    for f in files {
        let origin = f.display().to_string();
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{origin}: {e}"))?;
        packs.push(packs::parse(&origin, &text)?);
    }
    let agent_files = collect_toml(folder, &canon_folder, m.agents.as_deref(), "agents")?;
    let mut agents = Vec::new();
    for f in agent_files {
        let origin = f.display().to_string();
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{origin}: {e}"))?;
        agents.push(agents::parse(&origin, &text)?);
    }
    Ok(Plugin {
        name: m.name,
        description: m.description,
        dir: folder.to_owned(),
        packs,
        agents,
    })
}

fn resolve_within_folder(path: &Path, canon_folder: &Path) -> Result<PathBuf, String> {
    let shown = path.display();
    let _ = std::fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    let canon = std::fs::canonicalize(path).map_err(|e| format!("{shown}: {e}"))?;
    if !canon.starts_with(canon_folder) {
        return Err(format!("{shown}: path escapes plugin folder"));
    }
    if !std::fs::metadata(&canon)
        .map_err(|e| format!("{shown}: {e}"))?
        .is_file()
    {
        return Err(format!("{shown}: not a regular file"));
    }
    Ok(canon)
}

fn collect_toml(
    folder: &Path,
    canon_folder: &Path,
    listed: Option<&[String]>,
    default_sub: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    match listed {
        Some(list) => {
            for raw in list {
                let rel = Path::new(raw);
                let mut has_component = false;
                for comp in rel.components() {
                    has_component = true;
                    if !matches!(comp, Component::Normal(_)) {
                        return Err(format!(
                            "{}: invalid relative path `{raw}`",
                            folder.display()
                        ));
                    }
                }
                if !has_component {
                    return Err(format!(
                        "{}: empty path entry in manifest",
                        folder.display()
                    ));
                }
                let joined = folder.join(rel);
                let canon = resolve_within_folder(&joined, canon_folder)?;
                if seen.insert(canon) {
                    out.push(joined);
                }
            }
        }
        None => {
            let sub = folder.join(default_sub);
            match std::fs::symlink_metadata(&sub) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
                Err(e) => return Err(format!("{}: {e}", sub.display())),
            }
            let canon_sub =
                std::fs::canonicalize(&sub).map_err(|e| format!("{}: {e}", sub.display()))?;
            if !canon_sub.starts_with(canon_folder) {
                return Err(format!("{}: path escapes plugin folder", sub.display()));
            }
            if !std::fs::metadata(&canon_sub)
                .map_err(|e| format!("{}: {e}", sub.display()))?
                .is_dir()
            {
                return Err(format!("{}: not a directory", sub.display()));
            }
            let entries = std::fs::read_dir(&sub).map_err(|e| format!("{}: {e}", sub.display()))?;
            let mut candidates = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| format!("{}: {e}", sub.display()))?;
                let p = entry.path();
                if p.extension().is_none_or(|e| e != "toml") {
                    continue;
                }
                let ft = entry
                    .file_type()
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                if ft.is_dir() {
                    continue;
                }
                let canon = resolve_within_folder(&p, canon_folder)?;
                candidates.push((p, canon));
            }
            candidates.sort_by(|a, b| a.0.cmp(&b.0));
            for (p, canon) in candidates {
                if seen.insert(canon) {
                    out.push(p);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const PACK: &str = "version = 1\nname = \"elixir\"\nextensions = [\"ex\"]\n";

    #[test]
    fn loads_plugins_and_skips_broken_ones() {
        let d = temp_dir("plugins");
        write(
            &d.join("elixir/plugin.toml"),
            "version = 1\nname = \"elixir\"\ndescription = \"Elixir\"\n",
        );
        write(&d.join("elixir/packs/elixir.toml"), PACK);
        write(
            &d.join("listed/plugin.toml"),
            "version = 1\nname = \"listed\"\npacks = [\"my.toml\"]\n",
        );
        write(&d.join("listed/my.toml"), &PACK.replace("elixir", "lisp"));
        write(&d.join("no-manifest/packs/x.toml"), PACK);
        write(
            &d.join("future/plugin.toml"),
            "version = 2\nname = \"future\"\n",
        );
        write(
            &d.join("bad-pack/plugin.toml"),
            "version = 1\nname = \"bad\"\n",
        );
        write(&d.join("bad-pack/packs/x.toml"), "version = 1\n");
        write(
            &d.join("twin/plugin.toml"),
            "version = 1\nname = \"elixir\"\n",
        );

        let p = load(&d);
        let names: Vec<_> = p.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["elixir", "listed"]);
        assert_eq!(p.plugins[0].description, "Elixir");
        assert_eq!(p.plugins[0].packs[0].extensions, ["ex"]);
        assert_eq!(p.plugins[1].packs[0].name, "lisp");
        let w = p.warnings.join("\n");
        assert!(
            w.contains("no-manifest") && w.contains("no plugin.toml"),
            "{w}"
        );
        assert!(w.contains("plugin version 2"), "{w}");
        assert!(w.contains("bad-pack") && w.contains("name"), "{w}");
        assert!(w.contains("another plugin is named `elixir`"), "{w}");
        assert!(load(&d.join("missing")).plugins.is_empty());
    }

    #[test]
    fn loads_agent_packs_and_skips_a_plugin_with_a_broken_one() {
        let d = temp_dir("plugin-agents");
        let agent =
            include_str!("agents/claude.toml").replace("name = \"claude\"", "name = \"mine\"");
        write(
            &d.join("mine/plugin.toml"),
            "version = 1\nname = \"mine\"\n",
        );
        write(&d.join("mine/agents/mine.toml"), &agent);
        write(&d.join("mine/packs/elixir.toml"), PACK);
        write(
            &d.join("listed/plugin.toml"),
            "version = 1\nname = \"listed\"\nagents = [\"a.toml\"]\n",
        );
        write(
            &d.join("listed/a.toml"),
            &agent.replace("\"mine\"", "\"listed\""),
        );
        write(
            &d.join("broken/plugin.toml"),
            "version = 1\nname = \"broken\"\n",
        );
        write(
            &d.join("broken/agents/b.toml"),
            &agent.replace("version = 1", "version = 7"),
        );

        let p = load(&d);
        let names: Vec<_> = p.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["listed", "mine"]);
        assert_eq!(p.plugins[0].agents[0].name, "listed");
        assert_eq!(p.plugins[1].agents[0].name, "mine");
        assert_eq!(p.plugins[1].packs[0].name, "elixir");
        let w = p.warnings.join("\n");
        assert!(
            w.contains("b.toml") && w.contains("agent pack version 7"),
            "{w}"
        );
    }

    #[test]
    fn rejects_path_traversal_and_invalid_relative_paths() {
        let d = temp_dir("plugin-traversal");
        let plugins_dir = d.join("plugins");
        let outside_pack = d.join("outside/secret.toml");
        write(&outside_pack, PACK);
        let agent =
            include_str!("agents/claude.toml").replace("name = \"claude\"", "name = \"secret\"");
        write(&d.join("outside/agent.toml"), &agent);

        write(
            &plugins_dir.join("parent/plugin.toml"),
            "version = 1\nname = \"parent\"\npacks = [\"../../outside/secret.toml\"]\n",
        );
        let abs_escaped = outside_pack.display().to_string().replace('\\', "\\\\");
        write(
            &plugins_dir.join("abs/plugin.toml"),
            &format!("version = 1\nname = \"abs\"\npacks = [\"{abs_escaped}\"]\n"),
        );
        write(
            &plugins_dir.join("curdir/plugin.toml"),
            "version = 1\nname = \"curdir\"\npacks = [\"./my.toml\"]\n",
        );
        write(&plugins_dir.join("curdir/my.toml"), PACK);
        write(
            &plugins_dir.join("empty-entry/plugin.toml"),
            "version = 1\nname = \"empty-entry\"\npacks = [\"\"]\n",
        );
        write(
            &plugins_dir.join("agent-escape/plugin.toml"),
            "version = 1\nname = \"agent-escape\"\nagents = [\"../../outside/agent.toml\"]\n",
        );

        let p = load(&plugins_dir);
        assert!(
            p.plugins.is_empty(),
            "loaded unexpected plugins: {:?}",
            p.plugins
        );
        let w = p.warnings.join("\n");
        assert!(
            w.contains("parent") && w.contains("invalid relative path"),
            "{w}"
        );
        assert!(
            w.contains("abs") && w.contains("invalid relative path"),
            "{w}"
        );
        assert!(
            w.contains("curdir") && w.contains("invalid relative path"),
            "{w}"
        );
        assert!(
            w.contains("empty-entry") && w.contains("empty path entry"),
            "{w}"
        );
        assert!(
            w.contains("agent-escape") && w.contains("invalid relative path"),
            "{w}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escapes_in_plugins() {
        use std::os::unix::fs::symlink;

        let d = temp_dir("plugin-symlinks");
        let plugins_dir = d.join("plugins");
        let outside = d.join("outside");
        write(&outside.join("secret.toml"), PACK);
        write(
            &outside.join("ext-plugin/plugin.toml"),
            "version = 1\nname = \"ext-plugin\"\n",
        );
        write(&outside.join("ext-plugin/packs/elixir.toml"), PACK);
        write(
            &outside.join("ext-manifest.toml"),
            "version = 1\nname = \"ext-manifest\"\n",
        );

        std::fs::create_dir_all(&plugins_dir).unwrap();
        // 1. Symlinked plugin folder escaping plugins_dir
        symlink(outside.join("ext-plugin"), plugins_dir.join("linked-dir")).unwrap();

        // 2. Symlinked manifest escaping plugin folder
        std::fs::create_dir_all(plugins_dir.join("linked-manifest")).unwrap();
        symlink(
            outside.join("ext-manifest.toml"),
            plugins_dir.join("linked-manifest/plugin.toml"),
        )
        .unwrap();

        // 3. Symlinked explicit pack entry escaping plugin folder
        write(
            &plugins_dir.join("explicit-link/plugin.toml"),
            "version = 1\nname = \"explicit-link\"\npacks = [\"sub/link.toml\"]\n",
        );
        std::fs::create_dir_all(plugins_dir.join("explicit-link/sub")).unwrap();
        symlink(
            outside.join("secret.toml"),
            plugins_dir.join("explicit-link/sub/link.toml"),
        )
        .unwrap();

        // 4. Symlinked packs/ directory escaping plugin folder
        write(
            &plugins_dir.join("packs-dir-link/plugin.toml"),
            "version = 1\nname = \"packs-dir-link\"\n",
        );
        symlink(&outside, plugins_dir.join("packs-dir-link/packs")).unwrap();

        // 5. Symlinked .toml inside packs/ escaping plugin folder
        write(
            &plugins_dir.join("packs-file-link/plugin.toml"),
            "version = 1\nname = \"packs-file-link\"\n",
        );
        std::fs::create_dir_all(plugins_dir.join("packs-file-link/packs")).unwrap();
        symlink(
            outside.join("secret.toml"),
            plugins_dir.join("packs-file-link/packs/secret.toml"),
        )
        .unwrap();

        let p = load(&plugins_dir);
        assert!(
            p.plugins.is_empty(),
            "loaded unexpected plugins: {:?}",
            p.plugins
        );
        let w = p.warnings.join("\n");
        assert!(
            w.contains("linked-dir") && w.contains("symlinked plugin directory"),
            "{w}"
        );
        assert!(
            w.contains("linked-manifest") && w.contains("escapes plugin folder"),
            "{w}"
        );
        assert!(
            w.contains("explicit-link") && w.contains("escapes plugin folder"),
            "{w}"
        );
        assert!(
            w.contains("packs-dir-link") && w.contains("escapes plugin folder"),
            "{w}"
        );
        assert!(
            w.contains("packs-file-link") && w.contains("escapes plugin folder"),
            "{w}"
        );
    }

    #[test]
    fn rejects_empty_plugin_names_and_deduplicates_manifest_entries() {
        let d = temp_dir("plugin-empty-dup");
        write(
            &d.join("empty-name/plugin.toml"),
            "version = 1\nname = \"\"\n",
        );
        write(
            &d.join("blank-name/plugin.toml"),
            "version = 1\nname = \"  \\t \"\n",
        );
        write(
            &d.join("dups/plugin.toml"),
            "version = 1\nname = \"dups\"\npacks = [\"a.toml\", \"a.toml\"]\nagents = [\"ag.toml\", \"ag.toml\"]\n",
        );
        write(&d.join("dups/a.toml"), PACK);
        let agent =
            include_str!("agents/claude.toml").replace("name = \"claude\"", "name = \"dupag\"");
        write(&d.join("dups/ag.toml"), &agent);

        let p = load(&d);
        let names: Vec<_> = p.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["dups"]);
        assert_eq!(p.plugins[0].packs.len(), 1);
        assert_eq!(p.plugins[0].agents.len(), 1);
        let w = p.warnings.join("\n");
        assert!(
            w.contains("empty-name") && w.contains("cannot be empty"),
            "{w}"
        );
        assert!(
            w.contains("blank-name") && w.contains("cannot be empty"),
            "{w}"
        );
    }
}
