// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading the VS Code / TextMate ecosystem's files into the strict JSON giallo
//! takes: jsonc and plist documents, and color themes with `include`s or in the
//! older `.tmTheme` form.

use serde_json::{Map, Value, json};
use std::path::Path;

// ---------------------------------------------------------------- file reading

/// Parse JSON that may contain comments and trailing commas (VS Code's "jsonc").
pub fn parse_jsonc(src: &str) -> Result<Value, String> {
    // Walks bytes outside string literals; `f` decides what to emit at position i
    // and returns how many bytes it consumed.
    fn scan(b: &[u8], mut f: impl FnMut(&[u8], usize, &mut Vec<u8>) -> usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(b.len());
        let (mut i, mut in_str) = (0, false);
        while i < b.len() {
            let c = b[i];
            if in_str {
                out.push(c);
                if c == b'\\' && i + 1 < b.len() {
                    out.push(b[i + 1]);
                    i += 1;
                } else if c == b'"' {
                    in_str = false;
                }
                i += 1;
            } else if c == b'"' {
                in_str = true;
                out.push(c);
                i += 1;
            } else {
                i += f(b, i, &mut out);
            }
        }
        out
    }
    // Pass 1: strip comments.
    let no_comments = scan(src.as_bytes(), |b, i, out| {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            let mut j = i;
            while j < b.len() && b[j] != b'\n' {
                j += 1;
            }
            j - i
        } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut j = i + 2;
            while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                j += 1;
            }
            (j + 2).min(b.len()) - i
        } else {
            out.push(b[i]);
            1
        }
    });
    // Pass 2: drop trailing commas.
    let out = scan(&no_comments, |b, i, out| {
        if b[i] == b',' {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if matches!(b.get(j), Some(b'}' | b']')) {
                return 1;
            }
        }
        out.push(b[i]);
        1
    });
    let s = String::from_utf8(out).map_err(|e| e.to_string())?;
    serde_json::from_str(&s).map_err(|e| e.to_string())
}

fn plist_to_json(v: plist::Value) -> Value {
    match v {
        plist::Value::Dictionary(d) => {
            Value::Object(d.into_iter().map(|(k, v)| (k, plist_to_json(v))).collect())
        }
        plist::Value::Array(a) => Value::Array(a.into_iter().map(plist_to_json).collect()),
        plist::Value::String(s) => Value::String(s),
        plist::Value::Boolean(b) => Value::Bool(b),
        plist::Value::Integer(i) => i.as_signed().map_or(Value::Null, Value::from),
        plist::Value::Real(f) => Value::from(f),
        _ => Value::Null,
    }
}

/// Read a JSON (jsonc) or plist-XML document.
pub fn read_doc(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    if text.trim_start().starts_with('<') {
        plist::Value::from_reader_xml(text.as_bytes())
            .map(plist_to_json)
            .map_err(|e| e.to_string())
    } else {
        parse_jsonc(&text)
    }
}

pub(crate) struct ThemeParts {
    pub(crate) tokens: Vec<Value>,
    pub(crate) colors: Map<String, Value>,
    pub(crate) theme_type: Option<String>,
}

fn apply_global_settings(entry: &Value, colors: &mut Map<String, Value>) {
    for (from, to) in [
        ("foreground", "editor.foreground"),
        ("background", "editor.background"),
    ] {
        if let Some(c) = entry["settings"][from].as_str() {
            colors.insert(to.to_owned(), c.into());
        }
    }
}

pub(crate) fn token_colors(path: &Path, depth: usize) -> Result<ThemeParts, String> {
    if depth > 4 {
        return Err("theme include chain too deep".into());
    }
    let v = read_doc(path)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut parts = match v["include"].as_str() {
        Some(base) => {
            let base = dir.join(base);
            token_colors(&base, depth + 1).map_err(|e| format!("{}: {e}", base.display()))?
        }
        None => ThemeParts {
            tokens: Vec::new(),
            colors: Map::new(),
            theme_type: None,
        },
    };
    if let Some(t) = v["type"].as_str() {
        parts.theme_type = Some(t.to_owned());
    }
    let mut local_tokens = Vec::new();
    match &v["tokenColors"] {
        Value::Array(a) => local_tokens.extend(a.iter().cloned()),
        Value::String(p) => {
            let p = dir.join(p);
            let sub = read_doc(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            // a referenced .tmTheme keeps its rules under "settings"
            let arr = sub["settings"].as_array().or(sub["tokenColors"].as_array());
            local_tokens.extend(arr.into_iter().flatten().cloned());
        }
        _ => {}
    }
    // plain .tmTheme converted from plist
    if let Some(a) = v["settings"].as_array() {
        local_tokens.extend(a.iter().cloned());
    }
    // Drain all scope-less entries so child/later entries override base/earlier ones
    // without leaving scope-less entries in `tokens`.
    for entry in local_tokens {
        if entry.get("scope").is_none() {
            apply_global_settings(&entry, &mut parts.colors);
        } else {
            parts.tokens.push(entry);
        }
    }
    if let Some(c) = v["colors"].as_object() {
        parts.colors.extend(c.clone());
    }
    Ok(parts)
}

/// A color theme (VS Code JSON, with `include`s, or a plist .tmTheme) as the JSON
/// giallo reads, named `name`.
pub fn theme_json(path: &Path, name: &str) -> Result<Value, String> {
    let ThemeParts {
        tokens,
        mut colors,
        theme_type,
    } = token_colors(path, 0)?;
    let light = theme_type.as_deref() == Some("light");
    // giallo requires both; fall back to VS Code's defaults.
    let (fg, bg) = if light {
        ("#000000", "#ffffff")
    } else {
        ("#d4d4d4", "#1e1e1e")
    };
    colors
        .entry("editor.foreground")
        .or_insert_with(|| fg.into());
    colors
        .entry("editor.background")
        .or_insert_with(|| bg.into());
    Ok(json!({
        "name": name,
        "type": if light { "light" } else { "dark" },
        "colors": colors,
        "tokenColors": tokens,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc() {
        let v = parse_jsonc("{ // c\n \"a\": [1, 2, // x\n], /* x */ \"b\": \"//not\", }").unwrap();
        assert_eq!(v["a"][1], 2);
        assert_eq!(v["b"], "//not");
    }

    #[test]
    fn tm_theme() {
        let dir = crate::testutil::temp_dir("tm-theme");
        let p = dir.join("t.tmTheme");
        std::fs::write(
            &p,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>settings</key><array>
  <dict><key>settings</key><dict><key>foreground</key><string>#112233</string></dict></dict>
  <dict><key>scope</key><string>keyword</string>
        <key>settings</key><dict><key>foreground</key><string>#ff0000</string></dict></dict>
</array></dict></plist>"#,
        )
        .unwrap();
        let t = theme_json(&p, "T").unwrap();
        assert_eq!(t["colors"]["editor.foreground"], "#112233");
        assert_eq!(t["colors"]["editor.background"], "#1e1e1e");
        assert_eq!(t["tokenColors"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn theme_json_inherits_type_from_included_base_and_allows_child_override() {
        let dir = crate::testutil::temp_dir("tm-inherit-type");
        let base = dir.join("base.json");
        let child = dir.join("child.json");
        let dark_child = dir.join("dark-child.json");

        std::fs::write(&base, r#"{ "type": "light", "tokenColors": [] }"#).unwrap();
        std::fs::write(&child, r#"{ "include": "./base.json", "tokenColors": [] }"#).unwrap();
        std::fs::write(
            &dark_child,
            r#"{ "include": "./base.json", "type": "dark", "tokenColors": [] }"#,
        )
        .unwrap();

        let inherited = theme_json(&child, "Child").unwrap();
        assert_eq!(inherited["type"], "light");
        assert_eq!(inherited["colors"]["editor.foreground"], "#000000");
        assert_eq!(inherited["colors"]["editor.background"], "#ffffff");

        let overridden = theme_json(&dark_child, "DarkChild").unwrap();
        assert_eq!(overridden["type"], "dark");
        assert_eq!(overridden["colors"]["editor.foreground"], "#d4d4d4");
        assert_eq!(overridden["colors"]["editor.background"], "#1e1e1e");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn child_tm_theme_global_colors_override_included_base_and_drain_all_scopeless() {
        let dir = crate::testutil::temp_dir("tm-child-global-colors");
        let base_tm = dir.join("base.tmTheme");
        let child_tm = dir.join("child.tmTheme");
        let base_json = dir.join("base.json");
        let child_json = dir.join("child.json");

        std::fs::write(
            &base_tm,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>settings</key><array>
  <dict><key>settings</key><dict>
    <key>foreground</key><string>#111111</string>
    <key>background</key><string>#000000</string>
  </dict></dict>
  <dict><key>scope</key><string>comment</string>
        <key>settings</key><dict><key>foreground</key><string>#555555</string></dict></dict>
</array></dict></plist>"#,
        )
        .unwrap();
        std::fs::write(
            &child_tm,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>settings</key><array>
  <dict><key>settings</key><dict>
    <key>foreground</key><string>#222222</string>
  </dict></dict>
  <dict><key>scope</key><string>keyword</string>
        <key>settings</key><dict><key>foreground</key><string>#ff0000</string></dict></dict>
</array></dict></plist>"#,
        )
        .unwrap();
        std::fs::write(&base_json, r#"{ "tokenColors": "./base.tmTheme" }"#).unwrap();
        std::fs::write(
            &child_json,
            r#"{ "include": "./base.json", "tokenColors": "./child.tmTheme" }"#,
        )
        .unwrap();

        let doc = theme_json(&child_json, "Child").unwrap();
        assert_eq!(doc["colors"]["editor.foreground"], "#222222");
        assert_eq!(doc["colors"]["editor.background"], "#000000");

        let tokens = doc["tokenColors"].as_array().unwrap();
        assert_eq!(tokens.len(), 2);
        assert!(tokens.iter().all(|t| t.get("scope").is_some()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
