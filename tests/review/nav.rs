// SPDX-License-Identifier: GPL-3.0-or-later
//! Code navigation in a review: Peek Definition, Quick-Open and Open in Editor.

use crate::harness::*;

/// A repository where `total` is defined in `src/lib.rs` and the change under
/// review adds a call to it in `src/main.rs`.
fn calls_total(name: &str) -> World {
    let w = World::with(
        name,
        &[
            (
                "src/lib.rs",
                "pub fn total(x: i32) -> i32 {\n    x + 1\n}\n",
            ),
            ("src/main.rs", "fn main() {\n    println!(\"hi\");\n}\n"),
        ],
    );
    w.write(
        "src/main.rs",
        "fn main() {\n    let t = total(2);\n    println!(\"{t}\");\n}\n",
    );
    w
}

/// Send `c` and return the state it shows under `key`.
fn ask(r: &mut Review, c: Value, event: &str, key: &str) -> Value {
    r.send(c);
    r.expect(event).0[key].clone()
}

fn peek(r: &mut Review, symbol: &str, file: &str) -> Value {
    ask(
        r,
        json!({ "do": "peek", "symbol": symbol, "file": file }),
        "peek",
        "peek",
    )
}

/// `(path, line)` of each hit in `hits`.
fn places(hits: &Value) -> Vec<(String, u64)> {
    hits.as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["path"].as_str().unwrap().to_owned(),
                h["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn peek_finds_the_definition_and_points_references_in_the_diff_at_their_line() {
    let w = calls_total("nav-peek");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.send(json!({ "do": "peek", "symbol": "total", "file": "src/main.rs" }));
    let s = r.expect("peek");
    let p = &s.0["peek"];
    assert_eq!(places(&p["defs"]), [("src/lib.rs".to_owned(), 1)]);
    // The definition isn't part of the change: there's nowhere in the diff to jump.
    assert_eq!(p["defs"][0]["in_diff"], Value::Null);
    assert_eq!(places(&p["refs"]), [("src/main.rs".to_owned(), 2)]);
    // The call is the hunk's first added line, after "fn main() {" and the removal.
    let at = &p["refs"][0]["in_diff"];
    assert_eq!(at["file"], "src/main.rs");
    assert_eq!(at["hunk"], 0);
    let li = at["line"].as_u64().unwrap() as usize;
    let line = &s.file("src/main.rs")["hunks"][0]["lines"][li];
    assert_eq!(line, "+    let t = total(2);");
    // It opens on the definitions, and the definition is outside the diff: Enter
    // opens the editor there.
    assert_eq!(p["tab"], "definitions");
    assert_eq!(
        p["enter"],
        json!({ "editor": { "path": "src/lib.rs", "line": 1 } })
    );
    r.quit();
    r.finish();
}

#[test]
fn peek_for_references_opens_on_them_and_enter_jumps_to_the_line_in_the_diff() {
    let w = calls_total("nav-peek-refs");
    let mut r = w.review(&[]);
    r.open().unwrap();
    let p = ask(
        &mut r,
        json!({
            "do": "peek",
            "symbol": "total",
            "file": "src/main.rs",
            "tab": "references",
            "press_enter": true,
        }),
        "peek",
        "peek",
    );
    assert_eq!(p["tab"], "references");
    let at = &p["refs"][0]["in_diff"];
    assert_eq!(p["enter"], json!({ "jump": at }));
    // Enter selects the hunk, asks for the call's line, and highlights `total`.
    assert_eq!(
        p["landed"],
        json!({
            "hunk": { "file": "src/main.rs", "hunk": 0, "line": null },
            "line": at,
            "highlight": { "file": "src/main.rs", "ident": "total" },
        })
    );
    r.quit();
    r.finish();
}

#[test]
fn quick_open_enter_on_a_symbol_goes_to_its_line_and_highlights_it() {
    let w = calls_total("nav-quick-enter");
    w.write("src/util.rs", "pub fn tidy() {}\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    let v = ask(
        &mut r,
        json!({ "do": "quick_open", "query": "@tidy", "press_enter": true }),
        "quick_open",
        "landed",
    );
    assert_eq!(
        v,
        json!({
            "hunk": { "file": "src/util.rs", "hunk": 0, "line": null },
            "line": { "file": "src/util.rs", "hunk": 0, "line": 0 },
            "highlight": { "file": "src/util.rs", "ident": "tidy" },
        })
    );
    r.quit();
    r.finish();
}

#[test]
fn peek_with_no_definition_shows_the_references_instead() {
    // `helper` is only ever called: nothing in the repository defines it.
    let w = World::with("nav-peek-nodef", &[("a.rs", "fn main() {}\n")]);
    w.write("a.rs", "fn main() {\n    helper();\n}\n");
    w.write("b.rs", "fn other() {\n    helper();\n}\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    let p = ask(
        &mut r,
        json!({ "do": "peek", "symbol": "helper", "file": "a.rs", "select": 1 }),
        "peek",
        "peek",
    );
    assert_eq!(p["tab"], "references");
    assert_eq!(p["defs"], json!([]));
    // Same-extension files come first, then by path.
    assert_eq!(
        places(&p["refs"]),
        [("a.rs".to_owned(), 2), ("b.rs".to_owned(), 2)]
    );
    assert_eq!(p["selected"], 1);
    r.quit();
    r.finish();
}

#[test]
fn peek_of_something_that_is_not_an_identifier_finds_nothing() {
    let w = calls_total("nav-peek-junk");
    let mut r = w.review(&[]);
    r.open().unwrap();
    let p = peek(&mut r, "total(2)", "src/main.rs");
    assert_eq!(p["defs"], json!([]));
    assert_eq!(p["refs"], json!([]));
    r.quit();
    r.finish();
}

#[test]
fn peek_is_not_thrown_by_the_users_ripgrep_config() {
    let w = calls_total("nav-peek-rgrc");
    // A ripgreprc that adds a column number to every match.
    let rc = w.root.join("ripgreprc");
    std::fs::write(&rc, "--column\n").unwrap();
    let mut c = w.approbo(&[]);
    c.env("RIPGREP_CONFIG_PATH", &rc);
    let mut r = Review::start(&w, c, None);
    r.open().unwrap();
    let p = peek(&mut r, "total", "src/main.rs");
    assert_eq!(places(&p["defs"]), [("src/lib.rs".to_owned(), 1)]);
    assert_eq!(p["defs"][0]["text"], "pub fn total(x: i32) -> i32 {");
    r.quit();
    r.finish();
}

#[test]
fn quick_open_lists_changed_files_and_the_symbols_their_hunks_touch() {
    let w = calls_total("nav-quick");
    w.write("src/util.rs", "pub fn tidy() {}\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    let files = ask(
        &mut r,
        json!({ "do": "quick_open", "query": "util" }),
        "quick_open",
        "quick_open",
    );
    assert_eq!(files, json!([{ "file": "src/util.rs" }]));
    // `@` lists symbols only; `main` comes from the hunk in src/main.rs.
    let syms = ask(
        &mut r,
        json!({ "do": "quick_open", "query": "@" }),
        "quick_open",
        "quick_open",
    );
    let names: Vec<&str> = syms
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["symbol"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"main"), "{syms}");
    assert!(names.contains(&"tidy"), "{syms}");
    let tidy = syms
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["symbol"] == "tidy")
        .unwrap();
    assert_eq!(tidy["kind"], "fn");
    assert_eq!(
        tidy["at"],
        json!({ "file": "src/util.rs", "hunk": 0, "line": 0 })
    );
    r.quit();
    r.finish();
}

fn open_editor(r: &mut Review, file: &str, hunk: usize, line: Option<usize>) -> Value {
    ask(
        r,
        json!({ "do": "open_editor", "file": file, "hunk": hunk, "line": line }),
        "editor",
        "editor",
    )
}

fn assert_same_path(got: &str, expected: &std::path::Path) {
    assert_eq!(
        std::fs::canonicalize(got).unwrap_or_else(|e| panic!("canonicalize {got:?}: {e}")),
        std::fs::canonicalize(expected).unwrap(),
    );
}

#[test]
fn open_editor_uses_editor_and_opens_the_hunks_first_change_or_the_picked_line() {
    let w = World::with("nav-editor", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(5, "five")]));
    let mut c = w.approbo(&[]);
    c.env_remove("VISUAL").env("EDITOR", "nvim");
    let mut r = Review::start(&w, c, None);
    r.open().unwrap();

    // No line picked: the first changed line, which is line 5.
    let e = open_editor(&mut r, "a.txt", 0, None);
    assert_eq!(e["program"], "nvim");
    let args = e["args"].as_array().unwrap();
    assert_eq!(args.len(), 2, "{e}");
    assert_eq!(args[0], "+5");
    assert_same_path(args[1].as_str().unwrap(), &w.repo.join("a.txt"));
    assert_eq!(e["terminal"], true);

    // The hunk is lines 2-4, "-line 5", "+five", lines 6-8. A removed line opens
    // where it was: on the line that replaced it.
    let e = open_editor(&mut r, "a.txt", 0, Some(3));
    assert_eq!(e["line"], 5);
    let e = open_editor(&mut r, "a.txt", 0, Some(0));
    assert_eq!(e["line"], 2);
    r.quit();
    r.finish();
}

#[test]
fn open_editor_prefers_the_configured_editor_over_editor() {
    let w = World::with("nav-editor-config", &[("a.txt", "one\n")]);
    w.write("a.txt", "two\n");
    let cfg = w.home.join(".config/approbo");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), "[ui]\neditor = \"code\"\n").unwrap();
    let mut c = w.approbo(&[]);
    c.env_remove("VISUAL").env("EDITOR", "nvim");
    let mut r = Review::start(&w, c, None);
    r.open().unwrap();
    let e = open_editor(&mut r, "a.txt", 0, None);
    assert_eq!(e["program"], "code");
    let args = e["args"].as_array().unwrap();
    assert_eq!(args.len(), 2, "{e}");
    assert_eq!(args[0], "--goto");
    let path = args[1]
        .as_str()
        .unwrap()
        .strip_suffix(":1")
        .unwrap_or_else(|| panic!("expected <path>:1, got {}", args[1]));
    assert_same_path(path, &w.repo.join("a.txt"));
    assert_eq!(e["terminal"], false);
    r.quit();
    r.finish();
}

#[test]
fn open_editor_without_any_editor_set_says_how_to_set_one() {
    let w = World::with("nav-editor-none", &[("a.txt", "one\n")]);
    w.write("a.txt", "two\n");
    let mut c = w.approbo(&[]);
    c.env_remove("VISUAL").env_remove("EDITOR");
    let mut r = Review::start(&w, c, None);
    r.open().unwrap();
    r.send(json!({ "do": "open_editor", "file": "a.txt", "hunk": 0 }));
    let v = r.next_raw();
    assert_eq!(v["event"], "error", "{v}");
    assert!(v["error"].as_str().unwrap().contains("[ui] editor"), "{v}");
    r.quit();
    r.finish();
}
