// SPDX-License-Identifier: GPL-3.0-or-later
//! Jupyter notebooks (`.ipynb`): their cells, where each sits in the JSON, and
//! which lines of the JSON are what a person wrote (a cell's source and type)
//! rather than what running it left behind (outputs, execution counts,
//! metadata). Hunks that only touch the latter are folded as mechanical, and
//! the window's rendered view (`P`) draws the cells.

use std::ops::Range;

/// One cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// `code`, `markdown` or `raw`.
    pub kind: String,
    /// Set from nbformat 4.5 on.
    pub id: Option<String>,
    pub source: String,
    /// The lines of the JSON the cell's object spans.
    pub lines: Range<usize>,
    pub execution_count: Option<u64>,
    pub outputs: Vec<Output>,
}

/// What running a code cell left.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Printed text, a result's plain text, or an error.
    Text(String),
    /// A PNG, decoded from base64.
    Png(Vec<u8>),
    /// Something only a notebook shows: its MIME type.
    Other(String),
}

/// A notebook's cells and the language its code is in.
#[derive(Clone, Debug, PartialEq)]
pub struct Notebook {
    pub language: String,
    pub cells: Vec<Cell>,
}

/// Whether `path` is a notebook.
pub fn is_notebook(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".ipynb")
}

/// A notebook's cells, or `None` when the text isn't one.
pub fn read(text: &str) -> Option<Notebook> {
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let meta = doc.get("metadata");
    let language = meta
        .and_then(|m| {
            m.pointer("/kernelspec/language")
                .or(m.pointer("/language_info/name"))
        })
        .and_then(|l| l.as_str())
        .unwrap_or("python")
        .to_owned();
    let spans = scan(text).cells;
    let starts = line_starts(text);
    let line_of = |off: usize| starts.partition_point(|&s| s <= off).saturating_sub(1);
    let joined = |v: Option<&serde_json::Value>| match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|l| l.as_str()).collect(),
        _ => String::new(),
    };
    let cells = doc.get("cells")?.as_array()?;
    let out = cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let span = spans.get(i).cloned().unwrap_or(0..0);
            Cell {
                kind: c
                    .get("cell_type")
                    .and_then(|t| t.as_str())
                    .unwrap_or("code")
                    .to_owned(),
                id: c.get("id").and_then(|t| t.as_str()).map(str::to_owned),
                source: joined(c.get("source")),
                lines: line_of(span.start)..line_of(span.end.saturating_sub(1).max(span.start)) + 1,
                execution_count: c.get("execution_count").and_then(serde_json::Value::as_u64),
                outputs: c
                    .get("outputs")
                    .and_then(|o| o.as_array())
                    .map(|o| o.iter().map(|o| output(o, joined)).collect())
                    .unwrap_or_default(),
            }
        })
        .collect();
    Some(Notebook {
        language,
        cells: out,
    })
}

fn output(o: &serde_json::Value, joined: impl Fn(Option<&serde_json::Value>) -> String) -> Output {
    match o.get("output_type").and_then(|t| t.as_str()) {
        Some("stream") => Output::Text(joined(o.get("text"))),
        Some("error") => {
            let name = o.get("ename").and_then(|v| v.as_str()).unwrap_or("Error");
            let value = o.get("evalue").and_then(|v| v.as_str()).unwrap_or("");
            Output::Text(format!("{name}: {value}"))
        }
        _ => {
            let data = o.get("data");
            let png = data
                .and_then(|d| d.get("image/png"))
                .map(|v| joined(Some(v)))
                .and_then(|b| base64(&b));
            if let Some(png) = png {
                return Output::Png(png);
            }
            if let Some(t) = data.and_then(|d| d.get("text/plain")) {
                return Output::Text(joined(Some(t)));
            }
            let mime = data
                .and_then(|d| d.as_object())
                .and_then(|d| d.keys().next().cloned())
                .unwrap_or_else(|| "output".into());
            Output::Other(mime)
        }
    }
}

/// Standard base64, ignoring line breaks. `None` when it isn't.
fn base64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let clean: Vec<u8> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .take_while(|&b| b != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len().max(1)]);
    }
    Some(out)
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// What to call the cells a hunk changes, for its header: `In [3]`, `Markdown
/// cell 2`, `code cell 4` before it's run; two at most, then how many more.
/// `old` and `new` are the hunk's changed lines, in each version's JSON.
pub fn cells_named(
    old_nb: Option<&Notebook>,
    new_nb: Option<&Notebook>,
    old: &Range<usize>,
    new: &Range<usize>,
) -> Option<String> {
    // Lines only removed are named from the original.
    let (nb, r) = if new.is_empty() {
        (old_nb?, old)
    } else {
        (new_nb?, new)
    };
    let names: Vec<String> = nb
        .cells
        .iter()
        .enumerate()
        .filter(|(_, c)| r.start < c.lines.end && c.lines.start < r.end.max(r.start + 1))
        .map(|(i, c)| match (c.kind.as_str(), c.execution_count) {
            ("code", Some(n)) => format!("In [{n}]"),
            ("markdown", _) => format!("Markdown cell {}", i + 1),
            (k, _) => format!("{k} cell {}", i + 1),
        })
        .collect();
    match names.len() {
        0 => None,
        1 | 2 => Some(names.join(", ")),
        n => Some(format!("{}, {} +{} more", names[0], names[1], n - 2)),
    }
}

/// For each line of a notebook's JSON, whether it holds something a person
/// wrote: a cell's `source` or `cell_type`. `None` when it isn't a notebook.
pub fn authored_lines(text: &str) -> Option<Vec<bool>> {
    if !text.trim_start().starts_with('{') {
        return None;
    }
    let s = scan(text);
    s.saw_cells.then_some(s.authored)
}

/// What one pass over the JSON finds.
struct Scan {
    /// Byte spans of each cell's object.
    cells: Vec<Range<usize>>,
    authored: Vec<bool>,
    saw_cells: bool,
}

/// Where the scanner is: in an object (under which key), or an array.
enum Frame {
    Obj { key: Option<String>, want_key: bool },
    Arr,
}

/// The key a frame is under.
fn key(f: &Frame) -> Option<&str> {
    match f {
        Frame::Obj { key, .. } => key.as_deref(),
        Frame::Arr => None,
    }
}

/// Walk the JSON once, tracking the path to each token.
fn scan(text: &str) -> Scan {
    let b = text.as_bytes();
    let mut s = Scan {
        cells: Vec::new(),
        authored: vec![false; line_starts(text).len()],
        saw_cells: false,
    };
    let mut stack: Vec<Frame> = Vec::new();
    let mut line = 0;
    let mut i = 0;
    // Inside cells[i].source or cells[i].cell_type.
    let authored = |stack: &[Frame]| {
        stack.len() >= 3
            && key(&stack[0]) == Some("cells")
            && matches!(key(&stack[2]), Some("source" | "cell_type"))
    };
    let in_cells = |stack: &[Frame]| stack.len() == 2 && key(&stack[0]) == Some("cells");
    while i < b.len() {
        let c = b[i];
        match c {
            b'\n' => line += 1,
            b'{' | b'[' => {
                if c == b'{' && in_cells(&stack) {
                    s.cells.push(i..i);
                }
                stack.push(if c == b'{' {
                    Frame::Obj {
                        key: None,
                        want_key: true,
                    }
                } else {
                    Frame::Arr
                });
            }
            b'}' | b']' => {
                if authored(&stack) && stack.len() > 3 {
                    s.authored[line] = true;
                }
                stack.pop();
                if c == b'}'
                    && in_cells(&stack)
                    && let Some(span) = s.cells.last_mut()
                {
                    span.end = i + 1;
                }
            }
            b',' => {
                if let Some(Frame::Obj { want_key, .. }) = stack.last_mut() {
                    *want_key = true;
                }
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                let is_key = matches!(stack.last(), Some(Frame::Obj { want_key: true, .. }));
                if is_key {
                    let k = text.get(start..i.min(b.len())).unwrap_or("").to_owned();
                    if stack.len() == 1 && k == "cells" {
                        s.saw_cells = true;
                    }
                    if let Some(Frame::Obj { key, want_key }) = stack.last_mut() {
                        *key = Some(k);
                        *want_key = false;
                    }
                }
                if authored(&stack) {
                    s.authored[line] = true;
                }
            }
            c if !c.is_ascii_whitespace() && c != b':' && authored(&stack) => {
                s.authored[line] = true;
            }
            _ => {}
        }
        i += 1;
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn hunks_are_named_by_the_cells_they_change() {
        let text = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "metadata": {},
   "source": ["# Title"]
  },
  {
   "cell_type": "code",
   "execution_count": 3,
   "metadata": {},
   "outputs": [],
   "source": ["x = 1"]
  },
  {
   "cell_type": "code",
   "execution_count": null,
   "metadata": {},
   "outputs": [],
   "source": ["y = 2"]
  }
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}"##;
        let nb = read(text).unwrap();
        let name = |r: std::ops::Range<usize>| cells_named(None, Some(&nb), &(0..0), &r);
        assert_eq!(name(5..6).as_deref(), Some("Markdown cell 1"));
        assert_eq!(name(13..14).as_deref(), Some("In [3]"));
        assert_eq!(
            name(5..20).as_deref(),
            Some("Markdown cell 1, In [3] +1 more")
        );
        assert_eq!(name(19..20).as_deref(), Some("code cell 3"));
        assert_eq!(name(0..1), None);
        // Lines only removed are named from the original.
        assert_eq!(
            cells_named(Some(&nb), None, &(13..14), &(9..9)).as_deref(),
            Some("In [3]")
        );
    }

    use super::*;

    pub(crate) const NB: &str = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "id": "a1",
   "metadata": {},
   "source": [
    "# Title\n",
    "Some \"quoted\" text"
   ]
  },
  {
   "cell_type": "code",
   "execution_count": 3,
   "id": "b2",
   "metadata": {"tags": []},
   "outputs": [
    {"name": "stdout", "output_type": "stream", "text": ["hi\n"]},
    {"data": {"image/png": "iVBORw0KGgo=", "text/plain": ["<Figure>"]}, "output_type": "display_data"}
   ],
   "source": ["print('hi')"]
  }
 ],
 "metadata": {"kernelspec": {"language": "python"}},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

    #[test]
    fn reads_cells_their_lines_and_outputs() {
        let nb = read(NB).unwrap();
        assert_eq!(nb.language, "python");
        assert_eq!(nb.cells.len(), 2);
        let (md, code) = (&nb.cells[0], &nb.cells[1]);
        assert_eq!(md.kind, "markdown");
        assert_eq!(md.source, "# Title\nSome \"quoted\" text");
        assert_eq!(md.lines, 2..11);
        assert_eq!(code.lines, 11..22);
        assert_eq!(code.id.as_deref(), Some("b2"));
        assert_eq!(code.execution_count, Some(3));
        assert_eq!(code.outputs[0], Output::Text("hi\n".into()));
        assert_eq!(code.outputs[1], Output::Png(b"\x89PNG\r\n\x1a\n".to_vec()));
        assert!(read("not json").is_none());
    }

    #[test]
    fn authored_lines_are_sources_and_cell_types() {
        let a = authored_lines(NB).unwrap();
        let on: Vec<usize> = (0..a.len()).filter(|&i| a[i]).collect();
        // cell_type, the source key and lines, and its closing bracket, twice.
        assert_eq!(on, [3, 6, 7, 8, 9, 12, 20]);
        assert!(authored_lines("{\"a\": 1}").is_none());
        assert!(authored_lines("[1]").is_none());
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(base64("aGVs\nbG8=").unwrap(), b"hello");
        assert!(base64("a$b=").is_none());
    }
}
