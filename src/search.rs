// SPDX-License-Identifier: GPL-3.0-or-later
//! In-diff search shared by both interfaces: literal or regex queries with
//! case-sensitivity and whole-word toggles, match collection across hunks, and
//! byte/char span extraction for highlighting.

use crate::diff::FileDiff;
use crate::review::Review;
use regex::{Regex, RegexBuilder};
use std::ops::Range;

/// Search mode toggles matching standard code editors (`Aa`, `\b`, `.*`).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct SearchOpts {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// A compiled in-diff search query ready to match lines and extract ranges.
#[derive(Clone, Debug)]
pub struct CompiledSearch {
    re: Regex,
}

impl CompiledSearch {
    /// Compile `query` with `opts`. Returns `Ok(None)` for an empty query, or
    /// `Err(message)` when `opts.regex` is enabled and `query` is not a valid regex.
    pub fn compile(query: &str, opts: SearchOpts) -> Result<Option<Self>, String> {
        if query.is_empty() {
            return Ok(None);
        }
        let pattern = if opts.regex {
            let core_re = RegexBuilder::new(query)
                .case_insensitive(!opts.case_sensitive)
                .build()
                .map_err(|e| short_regex_err(&e))?;
            if !opts.whole_word {
                return Ok(Some(Self { re: core_re }));
            }
            let wrapped = format!(r"\b(?:{query})\b");
            if let Ok(re) = RegexBuilder::new(&wrapped)
                .case_insensitive(!opts.case_sensitive)
                .build()
            {
                return Ok(Some(Self { re }));
            }
            // A `(?x)` trailing `#` comment swallows the closing `)`: terminate
            // the comment with an actual newline before `)` (ignored in `(?x)`).
            format!("\\b(?:{query}\n)\\b")
        } else {
            let core = regex::escape(query);
            if opts.whole_word {
                let lead = if query.chars().next().is_some_and(is_word_char) {
                    r"\b"
                } else {
                    ""
                };
                let trail = if query.chars().next_back().is_some_and(is_word_char) {
                    r"\b"
                } else {
                    ""
                };
                format!("{lead}(?:{core}){trail}")
            } else {
                core
            }
        };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .build()
            .map_err(|e| short_regex_err(&e))?;
        Ok(Some(Self { re }))
    }

    /// How many non-empty matches `line` holds. The ranges functions below return
    /// the same matches in the same order, so a match's index works with either.
    pub fn count(&self, line: &str) -> usize {
        self.re
            .find_iter(line)
            .filter(|m| m.start() < m.end())
            .count()
    }

    /// Non-overlapping byte ranges of non-empty matches in `line`.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn find_byte_ranges(&self, line: &str) -> Vec<Range<usize>> {
        self.re
            .find_iter(line)
            .filter(|m| m.start() < m.end())
            .map(|m| m.start()..m.end())
            .collect()
    }

    /// Non-overlapping character index ranges of non-empty matches in `line`.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn find_char_ranges(&self, line: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut byte_pos = 0;
        let mut char_pos = 0;
        for m in self.re.find_iter(line) {
            if m.start() == m.end() {
                continue;
            }
            char_pos += line[byte_pos..m.start()].chars().count();
            let start = char_pos;
            char_pos += line[m.start()..m.end()].chars().count();
            byte_pos = m.end();
            out.push((start, char_pos));
        }
        out
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn short_regex_err(e: &regex::Error) -> String {
    match e {
        regex::Error::Syntax(s) => s
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().to_owned())
            .unwrap_or_else(|| "invalid regex".into()),
        regex::Error::CompiledTooBig(_) => "regex is too large".into(),
        _ => "invalid regex".into(),
    }
}

/// Every match of `compiled` in the diff's lines, one per occurrence.
fn collect_matches(files: &[FileDiff], compiled: &CompiledSearch) -> Vec<Match> {
    let mut out = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        for (hi, h) in f.hunks.iter().enumerate() {
            for (li, l) in h.lines.iter().enumerate() {
                let n = compiled.count(&l.text);
                out.extend((0..n).map(|nth| Match { fi, hi, li, nth }));
            }
        }
    }
    out
}

/// One occurrence of the query: its file, hunk and line within the hunk, and which
/// of that line's matches it is, counting from 0 in
/// [`CompiledSearch::find_byte_ranges`] order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Match {
    pub fi: usize,
    pub hi: usize,
    pub li: usize,
    pub nth: usize,
}

/// The in-diff search both interfaces keep: the query, its options, and the lines
/// it matches. After changing `query` or `opts`, call [`Search::edited`] so the
/// matches follow.
#[derive(Default)]
pub struct Search {
    /// Whether the search shows: its matches are highlighted and counted.
    active: bool,
    pub query: String,
    pub opts: SearchOpts,
    compiled: Option<CompiledSearch>,
    error: Option<String>,
    matches: Vec<Match>,
    current: usize,
}

impl Search {
    /// Show the search, matched against `files` as they are now.
    pub fn open(&mut self, files: &[FileDiff]) {
        self.active = true;
        self.recompute(files);
    }

    /// Stop showing the search. The query and options stay for next time.
    pub fn close(&mut self) {
        self.active = false;
        self.matches = Vec::new();
        self.compiled = None;
        self.error = None;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Call after changing `query` or `opts`: the matches are found again, and the
    /// current one goes back to the first.
    pub fn edited(&mut self, files: &[FileDiff]) {
        self.current = 0;
        self.recompute(files);
    }

    /// Match against `files` again, e.g. after a reload, keeping the current match
    /// in range. Does nothing while the search is closed.
    pub fn recompute(&mut self, files: &[FileDiff]) {
        self.matches = Vec::new();
        self.compiled = None;
        self.error = None;
        if !self.active {
            return;
        }
        match CompiledSearch::compile(&self.query, self.opts) {
            Ok(Some(c)) => {
                self.matches = collect_matches(files, &c);
                self.compiled = Some(c);
            }
            Ok(None) => {}
            Err(e) => self.error = Some(e),
        }
        self.current = self.current.min(self.matches.len().saturating_sub(1));
    }

    /// Move `delta` matches on, wrapping at either end. False when nothing matches.
    pub fn step(&mut self, delta: isize) -> bool {
        let n = self.matches().len();
        if n == 0 {
            return false;
        }
        self.current =
            (self.current.min(n - 1) as i128 + delta as i128).rem_euclid(n as i128) as usize;
        true
    }

    /// Select the current match's hunk and ask for its line to be scrolled to
    /// ([`Review::jump_to`]). False when there is no current match.
    pub fn go(&self, r: &mut Review) -> bool {
        let Some(m) = self.current_match() else {
            return false;
        };
        r.jump_to(m.fi, m.hi, Some(m.li), None);
        true
    }

    /// The compiled query, while the search shows and the query is valid.
    pub fn compiled(&self) -> Option<&CompiledSearch> {
        self.compiled.as_ref().filter(|_| self.active)
    }

    /// Every occurrence, in diff order; none while the search is hidden.
    pub fn matches(&self) -> &[Match] {
        if self.active { &self.matches } else { &[] }
    }

    /// Index of the current match in [`Search::matches`].
    pub fn current(&self) -> usize {
        self.current
    }

    pub fn current_match(&self) -> Option<Match> {
        self.matches().get(self.current).copied()
    }

    /// Why the query doesn't compile, when it's an invalid regex.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_case_insensitive_literal() {
        let s = CompiledSearch::compile("foo.bar", SearchOpts::default())
            .unwrap()
            .unwrap();
        assert_eq!(s.count("x Foo.Bar y"), 1);
        assert_eq!(s.count("x fooXbar y"), 0);
        assert_eq!(s.find_char_ranges("a FOO.bar b"), vec![(2, 9)]);
    }

    #[test]
    fn case_sensitive_matches_exact_case() {
        let opts = SearchOpts {
            case_sensitive: true,
            ..Default::default()
        };
        let s = CompiledSearch::compile("Foo", opts).unwrap().unwrap();
        assert_eq!(s.count("let Foo = 1;"), 1);
        assert_eq!(s.count("let foo = 1;"), 0);
    }

    #[test]
    fn whole_word_skips_partial_identifiers() {
        let opts = SearchOpts {
            whole_word: true,
            ..Default::default()
        };
        let s = CompiledSearch::compile("run", opts).unwrap().unwrap();
        assert_eq!(s.count("fn run() {}"), 1);
        assert_eq!(s.count("fn runner() {}"), 0);
        assert_eq!(s.count("let overrun = 1;"), 0);
        assert_eq!(s.find_byte_ranges("runner run()"), vec![7..10]);
    }

    #[test]
    fn regex_mode_and_invalid_pattern() {
        let opts = SearchOpts {
            regex: true,
            ..Default::default()
        };
        let s = CompiledSearch::compile(r"fn\s+\w+", opts).unwrap().unwrap();
        assert_eq!(s.count("pub fn hello_world()"), 1);
        assert_eq!(s.find_char_ranges("pub fn hello()"), vec![(4, 12)]);

        let err = CompiledSearch::compile("[unclosed", opts).unwrap_err();
        assert!(!err.is_empty());
    }

    fn at(fi: usize, hi: usize, li: usize, nth: usize) -> Match {
        Match { fi, hi, li, nth }
    }

    #[test]
    fn search_steps_through_matches_and_jumps_to_them() {
        let mut r = crate::review::tests::review();
        let mut s = Search {
            query: "L".into(),
            ..Default::default()
        };
        s.open(&r.files);
        // a.txt's second hunk: the removed `l` and the added `L`, case-insensitively.
        assert_eq!(s.matches(), &[at(0, 1, 3, 0), at(0, 1, 4, 0)]);
        assert!(s.go(&mut r));
        assert_eq!(r.sel_pair(), Some((0, 1)));
        assert_eq!(r.jump_line, Some((0, 1, 3)));
        assert!(s.step(1));
        assert_eq!(s.current_match(), Some(at(0, 1, 4, 0)));
        assert!(s.step(1));
        assert_eq!(s.current(), 0);
        assert!(s.step(-1));
        assert_eq!(s.current(), 1);

        // Closing hides the matches but keeps the query for next time.
        s.close();
        assert!(s.matches().is_empty() && s.compiled().is_none());
        assert!(!s.step(1));
        s.open(&r.files);
        assert_eq!(s.current_match(), Some(at(0, 1, 4, 0)));

        // An edit starts over from the first match, and a bad regex says why.
        s.opts.case_sensitive = true;
        s.edited(&r.files);
        assert_eq!(s.matches(), &[at(0, 1, 4, 0)]);
        s.opts.regex = true;
        s.query = "[".into();
        s.edited(&r.files);
        assert!(s.error().is_some());
        assert!(s.matches().is_empty() && !s.go(&mut r));
    }

    #[test]
    fn each_occurrence_on_a_line_is_its_own_match() {
        let mut r = crate::review::tests::review();
        // b.txt's one hunk is `-x` and `+y`; give `+y` three `y`s.
        r.files[1].hunks[0].lines[1].text = "y-y-y".into();
        let mut s = Search {
            query: "y".into(),
            ..Default::default()
        };
        s.open(&r.files);
        assert_eq!(
            s.matches(),
            &[at(1, 0, 1, 0), at(1, 0, 1, 1), at(1, 0, 1, 2)]
        );
        // Next stays on the line, moving through its occurrences, then wraps.
        assert!(s.step(1));
        assert_eq!(s.current_match(), Some(at(1, 0, 1, 1)));
        assert!(s.step(1));
        assert!(s.step(1));
        assert_eq!(s.current_match(), Some(at(1, 0, 1, 0)));
        let ranges = s.compiled().unwrap().find_byte_ranges("y-y-y");
        assert_eq!(ranges.len(), s.matches().len());
    }

    #[test]
    fn utf8_char_ranges_are_accurate() {
        let s = CompiledSearch::compile("café", SearchOpts::default())
            .unwrap()
            .unwrap();
        assert_eq!(s.find_char_ranges("→ Café!"), vec![(2, 6)]);
        assert_eq!(s.find_byte_ranges("→ Café!"), vec![4..9]);
    }

    #[test]
    fn closed_search_releases_matches_and_skips_recompute() {
        let r = crate::review::tests::review();
        let mut s = Search {
            query: "L".into(),
            ..Default::default()
        };
        s.open(&r.files);
        assert_eq!(s.matches.len(), 2);
        assert!(s.step(1));
        assert_eq!(s.current(), 1);

        // Closing frees match buffer and compiled regex while keeping query and cursor.
        s.close();
        assert!(s.matches.is_empty());
        assert_eq!(s.matches.capacity(), 0);
        assert!(s.compiled.is_none());
        assert!(s.error.is_none());

        // Recomputing while closed does not compile or scan (even with an invalid regex).
        s.opts.regex = true;
        s.query = "[unclosed".into();
        s.recompute(&r.files);
        assert!(s.matches.is_empty());
        assert!(s.compiled.is_none());
        assert!(s.error.is_none());
        assert_eq!(s.current(), 1);

        // Reopening with a valid query restores matches and preserves the cursor.
        s.opts.regex = false;
        s.query = "L".into();
        s.open(&r.files);
        assert_eq!(s.matches.len(), 2);
        assert_eq!(s.current(), 1);
    }

    #[test]
    fn whole_word_punctuation_queries_match_without_spurious_boundaries() {
        let opts = SearchOpts {
            whole_word: true,
            ..Default::default()
        };
        let call = CompiledSearch::compile("foo()", opts).unwrap().unwrap();
        assert_eq!(call.count("foo();"), 1);
        assert_eq!(call.count("x foo() y"), 1);
        assert_eq!(call.count("barfoo()"), 0);

        let path = CompiledSearch::compile("::bar", opts).unwrap().unwrap();
        assert_eq!(path.count("use ::bar;"), 1);
        assert_eq!(path.count("crate::bar"), 1);
        assert_eq!(path.count("::bar2"), 0);

        let eq = CompiledSearch::compile("==", opts).unwrap().unwrap();
        assert_eq!(eq.count("a == b"), 1);
        assert_eq!(eq.count("a==b"), 1);
    }

    #[test]
    fn whole_word_regex_with_extended_mode_trailing_comment_compiles_and_matches() {
        let opts = SearchOpts {
            regex: true,
            whole_word: true,
            ..Default::default()
        };
        let s = CompiledSearch::compile("(?x) foo # trailing comment", opts)
            .unwrap()
            .unwrap();
        assert_eq!(s.count("let foo = foobar;"), 1);
        assert_eq!(s.find_byte_ranges("let foo = foobar;"), vec![4..7]);

        // Normal whole-word regex without (?x) must still match single-line text.
        let plain = CompiledSearch::compile("foo|bar", opts).unwrap().unwrap();
        assert_eq!(plain.count("foo bar baz"), 2);
    }

    #[test]
    fn recompute_clamps_current_when_match_count_shrinks() {
        let mut r = crate::review::tests::review();
        r.files[1].hunks[0].lines[1].text = "y-y-y-y-y".into();
        let mut s = Search {
            query: "y".into(),
            ..Default::default()
        };
        s.open(&r.files);
        assert_eq!(s.matches().len(), 5);
        // Move to the last match (index 4).
        assert!(s.step(-1));
        assert_eq!(s.current(), 4);

        // Shrink matches from 5 to 3: cursor clamps to index 2 (not 4 % 3 == 1).
        r.files[1].hunks[0].lines[1].text = "y-y-y".into();
        s.recompute(&r.files);
        assert_eq!(s.matches().len(), 3);
        assert_eq!(s.current(), 2);

        // Shrink to 0: cursor clamps to 0.
        r.files[1].hunks[0].lines[1].text = "none".into();
        s.recompute(&r.files);
        assert_eq!(s.matches().len(), 0);
        assert_eq!(s.current(), 0);
    }

    #[test]
    fn step_handles_extreme_deltas_without_overflow() {
        let mut r = crate::review::tests::review();
        r.files[1].hunks[0].lines[1].text = "y-y-y".into();
        let mut s = Search {
            query: "y".into(),
            ..Default::default()
        };
        s.open(&r.files);
        assert!(s.step(1));
        assert_eq!(s.current(), 1);

        assert!(s.step(isize::MAX));
        assert!(s.current() < 3);
        assert!(s.step(isize::MIN));
        assert!(s.current() < 3);
    }
}
