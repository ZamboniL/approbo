// SPDX-License-Identifier: GPL-3.0-or-later
//! Every action a workflow uses is pinned to an exact version and recorded in
//! `.github/workflows/actions.lock`, so a moved tag can't change what CI runs.

use std::collections::BTreeSet;
use std::path::Path;

/// `owner/repo@version`, lowercased, for each `uses:` in `text`. A reusable
/// workflow from this repository (`./...`, or `$/...` for the same commit)
/// isn't an action, so it isn't locked.
fn uses(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim().trim_start_matches("- ").trim_start();
            let u = l.strip_prefix("uses:")?.trim();
            let u = u
                .split('#')
                .next()
                .unwrap_or(u)
                .trim()
                .trim_matches(['\'', '"']);
            (!u.starts_with("./") && !u.starts_with("$/")).then(|| u.to_ascii_lowercase())
        })
        .collect()
}

/// The lockfile's `workflows:` section: workflow path -> its actions.
fn locked(text: &str) -> Vec<(String, BTreeSet<String>)> {
    let mut out: Vec<(String, BTreeSet<String>)> = Vec::new();
    let mut in_workflows = false;
    for l in text.lines() {
        if !l.starts_with(' ') {
            in_workflows = l.trim_end() == "workflows:";
            continue;
        }
        if !in_workflows {
            continue;
        }
        let t = l.trim();
        if let Some(item) = t.strip_prefix("- ") {
            if let Some((_, set)) = out.last_mut() {
                set.insert(item.trim_matches('\'').to_ascii_lowercase());
            }
        } else if let Some(path) = t.strip_suffix(':').or_else(|| t.strip_suffix(": []")) {
            out.push((path.trim_matches('\'').to_owned(), BTreeSet::new()));
        }
    }
    out
}

#[test]
fn every_action_is_pinned_and_locked() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lock = std::fs::read_to_string(root.join(".github/workflows/actions.lock")).unwrap();
    let locked = locked(&lock);
    let mut workflows: Vec<_> = std::fs::read_dir(root.join(".github/workflows"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yml" || e == "yaml"))
        .collect();
    workflows.sort();
    assert!(!workflows.is_empty());
    for wf in workflows {
        let rel = format!(
            ".github/workflows/{}",
            wf.file_name().unwrap().to_string_lossy()
        );
        let used = uses(&std::fs::read_to_string(&wf).unwrap());
        for u in &used {
            let version = u.rsplit_once('@').map_or("", |(_, v)| v);
            let exact = version.trim_start_matches('v').split('.').count() == 3
                || (version.len() == 40 && version.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(exact, "{rel}: {u} isn't pinned to an exact version");
        }
        let entry = locked.iter().find(|(p, _)| *p == rel);
        let Some((_, set)) = entry else {
            panic!("{rel} isn't in actions.lock");
        };
        assert_eq!(set, &used, "{rel}: actions.lock doesn't match its actions");
        for u in &used {
            assert!(
                lock.to_ascii_lowercase().contains(&format!("    '{u}':")),
                "{u} has no entry in actions.lock's dependencies"
            );
        }
    }
}
