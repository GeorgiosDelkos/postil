//! Colors YAML a line at a time.
//!
//! No grammar does it: the scanner of `tree-sitter-yaml` (0.7.2) writes past its buffer at 254
//! nested blocks, and tree-sitter then aborts the process. A pull request of anyone's may hold
//! such a file. A line at a time also suits a diff, which starts in the middle of a document.
//! What it gives up is a quoted or a plain text that runs over several lines, which is colored
//! as if each line stood alone. A block text and a list in brackets go on.

use std::ops::Range;

/// The classes of `STYLES` (super) that YAML's parts take.
const KEY: &str = "f";
const PUNCTUATION: &str = "p";
const TEXT: &str = "s";
const LITERAL: &str = "o";
const COMMENT: &str = "m";

const BLANKS: [char; 2] = [' ', '\t'];

/// Gives `push` every byte of `text`, in order: ranges with the class that colors each, `""`
/// for none. Takes time in proportion to the text.
pub(super) fn color(text: &str, push: impl FnMut(&'static str, Range<usize>)) {
    let mut painter = Painter {
        text,
        at: 0,
        depth: 0,
        push,
    };
    // The column of the line that opened the brackets which are open.
    let mut opener = 0;
    // The column of what a block text (`run: |`) belongs to: it goes on while lines are deeper.
    let mut block = None;
    for line in text.split_inclusive('\n') {
        let end = painter.at + line.len();
        let content = painter.at + line.trim_end().len();
        let indent = line.len() - line.trim_start_matches(' ').len();
        let is_blank = content == painter.at;
        let first = line[indent..].bytes().next();

        // A diff may leave out the line that closes them: a line that is no deeper starts anew.
        if !is_blank && indent <= opener && !matches!(first, Some(b']' | b'}')) {
            painter.depth = 0;
        }

        if painter.depth > 0 {
            painter.value(content);
        } else if block.is_some_and(|parent| is_blank || indent > parent) {
            painter.paint(TEXT, content);
        } else {
            block = painter.line(content);
            opener = indent;
        }

        painter.paint("", end);
    }
}

struct Painter<'a, P> {
    text: &'a str,
    /// Where the next range starts.
    at: usize,
    /// How many brackets of lists and maps written in them (`[1, {a: 2}]`) are open.
    depth: usize,
    push: P,
}

impl<P: FnMut(&'static str, Range<usize>)> Painter<'_, P> {
    /// Colors up to `end`, of which no byte before [`Self::at`] is.
    fn paint(&mut self, class: &'static str, end: usize) {
        if end > self.at {
            (self.push)(class, self.at..end);
            self.at = end;
        }
    }

    /// What is left before `end`.
    fn rest(&self, end: usize) -> &str {
        &self.text[self.at..end]
    }

    fn skip_blanks(&mut self, end: usize) {
        let rest = self.rest(end);
        let blanks = rest.len() - rest.trim_start_matches(BLANKS).len();
        self.paint("", self.at + blanks);
    }

    /// Colors one line, up to `end`. Returns the column a block text that it opens belongs to.
    fn line(&mut self, end: usize) -> Option<usize> {
        let start = self.at;
        if ["---", "..."].iter().any(|mark| {
            let after = self.rest(end).strip_prefix(mark);
            after.is_some_and(|after| after.is_empty() || after.starts_with(BLANKS))
        }) {
            self.paint(PUNCTUATION, start + 3);
        }

        self.skip_blanks(end);
        let mut column = self.at - start;
        while ["-", "?", ":"].iter().any(|mark| {
            let after = self.rest(end).strip_prefix(mark);
            after.is_some_and(|after| after.is_empty() || after.starts_with(BLANKS))
        }) {
            column = self.at - start;
            self.paint(PUNCTUATION, self.at + 1);
            self.skip_blanks(end);
        }

        // An anchor or a tag of what follows, which may be a key.
        while self.rest(end).starts_with(['&', '!']) {
            self.paint(LITERAL, self.at + name_len(self.rest(end), false));
            self.skip_blanks(end);
        }

        if let Some(key) = key_len(self.rest(end)) {
            column = self.at - start;
            self.paint(KEY, self.at + key);
            self.skip_blanks(end);
            self.paint(PUNCTUATION, self.at + 1);
        }

        self.value(end).then_some(column)
    }

    /// Colors a value, up to `end`; returns whether it opens a block text.
    fn value(&mut self, end: usize) -> bool {
        loop {
            self.skip_blanks(end);
            let is_flow = self.depth > 0;
            let rest = self.rest(end);
            let Some(first) = rest.bytes().next() else {
                return false;
            };

            let (class, len) = match first {
                b'#' => (COMMENT, rest.len()),
                b'"' | b'\'' => {
                    let len = quoted_len(rest);
                    let is_key = is_flow && rest[len..].trim_start_matches(BLANKS).starts_with(':');

                    (if is_key { KEY } else { TEXT }, len)
                }
                b'&' | b'*' | b'!' => (LITERAL, name_len(rest, is_flow)),
                b'|' | b'>' if !is_flow => {
                    let header = rest.find(BLANKS).unwrap_or(rest.len());
                    self.paint(PUNCTUATION, self.at + header);
                    self.skip_blanks(end);
                    self.paint(COMMENT, end);

                    return true;
                }
                b'[' | b'{' => {
                    self.depth += 1;
                    (PUNCTUATION, 1)
                }
                b']' | b'}' if is_flow => {
                    self.depth -= 1;
                    (PUNCTUATION, 1)
                }
                b',' | b':' if is_flow => (PUNCTUATION, 1),
                _ => {
                    let len = plain_len(rest, is_flow);
                    let is_key = is_flow && rest[len..].starts_with(':');
                    let class = match &rest[..len] {
                        _ if is_key => KEY,
                        word if is_literal(word) => LITERAL,
                        _ => TEXT,
                    };
                    (class, len)
                }
            };
            self.paint(class, self.at + len);
        }
    }
}

/// How long the anchor, alias or tag at the start of `rest` is, one byte at least.
fn name_len(rest: &str, is_flow: bool) -> usize {
    rest.find(|c| BLANKS.contains(&c) || (is_flow && matches!(c, ',' | ']' | '}')))
        .unwrap_or(rest.len())
}

/// How long the key at the start of `rest` is, which a colon ends; `None` for no key.
fn key_len(rest: &str) -> Option<usize> {
    let first = rest.bytes().next()?;
    if matches!(first, b'"' | b'\'') {
        let len = quoted_len(rest);
        let after = rest[len..].trim_start_matches(BLANKS);

        return (colon_at(after) == Some(0)).then_some(len);
    }

    if b"#[]{},&*!|>%@`".contains(&first) {
        return None;
    }

    let key = rest[..colon_at(rest)?].trim_end_matches(BLANKS);

    (!key.is_empty()).then_some(key.len())
}

/// Where the first colon of `rest` is that ends a key: a space or nothing follows it, and no
/// comment starts before it.
fn colon_at(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let ends = |at: usize| matches!(bytes.get(at), None | Some(b' ' | b'\t'));
    let found = (0..bytes.len()).find(|&at| {
        (bytes[at] == b':' && ends(at + 1)) || (bytes[at] == b'#' && at > 0 && ends(at - 1))
    })?;

    (bytes[found] == b':').then_some(found)
}

/// How long the quoted text at the start of `rest` is, with its quotes; all of it when no quote
/// closes it.
fn quoted_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let quote = bytes[0];
    let mut at = 1;
    while at < bytes.len() {
        if bytes[at] == quote {
            return at + 1;
        }

        at += if bytes[at] == b'\\' && quote == b'"' {
            2
        } else {
            1
        };
    }

    bytes.len()
}

/// How long the unquoted value at the start of `rest` is, one byte at least: up to a comment,
/// and in a list or map on one line (`is_flow`) up to what separates its parts.
fn plain_len(rest: &str, is_flow: bool) -> usize {
    let bytes = rest.as_bytes();
    let is_blank = |at: usize| matches!(bytes.get(at), None | Some(b' ' | b'\t'));
    let end = (1..bytes.len()).find(|&at| match bytes[at] {
        b'#' => is_blank(at - 1),
        b',' | b']' | b'}' => is_flow,
        b':' => is_flow && is_blank(at + 1),
        _ => false,
    });

    rest[..end.unwrap_or(rest.len())]
        .trim_end_matches(BLANKS)
        .len()
}

/// Whether `word` is a number, true, false or nothing.
fn is_literal(word: &str) -> bool {
    let is_word = ["true", "false", "null", "~"]
        .iter()
        .any(|known| known.eq_ignore_ascii_case(word));

    is_word || (word.bytes().any(|byte| byte.is_ascii_digit()) && word.parse::<f64>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colored parts of `text`, having checked that the ranges are all of it, in order.
    fn parts(text: &str) -> Vec<(&'static str, &str)> {
        let mut at = 0;
        let mut found = Vec::new();
        color(text, |class, range| {
            assert_eq!(range.start, at, "{text:?}");
            at = range.end;
            if !class.is_empty() {
                found.push((class, &text[range]));
            }
        });
        assert_eq!(at, text.len(), "{text:?}");

        found
    }

    #[test]
    fn a_step_of_a_workflow_is_colored_by_its_parts() {
        assert_eq!(
            parts("      - uses: actions/checkout@3d3c # v7.0.1\n"),
            [
                (PUNCTUATION, "-"),
                (KEY, "uses"),
                (PUNCTUATION, ":"),
                (TEXT, "actions/checkout@3d3c"),
                (COMMENT, "# v7.0.1"),
            ]
        );
        assert_eq!(
            parts("\"on\": {branches: [main, 'a # b'], deep: 2}\r\n"),
            [
                (KEY, "\"on\""),
                (PUNCTUATION, ":"),
                (PUNCTUATION, "{"),
                (KEY, "branches"),
                (PUNCTUATION, ":"),
                (PUNCTUATION, "["),
                (TEXT, "main"),
                (PUNCTUATION, ","),
                (TEXT, "'a # b'"),
                (PUNCTUATION, "]"),
                (PUNCTUATION, ","),
                (KEY, "deep"),
                (PUNCTUATION, ":"),
                (LITERAL, "2"),
                (PUNCTUATION, "}"),
            ]
        );
        // A colon inside a value ends no key.
        assert_eq!(parts("https://o.r/a#b"), [(TEXT, "https://o.r/a#b")]);
    }

    #[test]
    fn a_list_in_brackets_goes_on_until_it_closes_or_a_line_starts_anew() {
        let colored = parts("node: [\n  18, # old\n  *next,\n]\nos: {\"a\": 1,\nname: b, c\n");
        assert_eq!(
            colored[2..],
            [
                (PUNCTUATION, "["),
                (LITERAL, "18"),
                (PUNCTUATION, ","),
                (COMMENT, "# old"),
                (LITERAL, "*next"),
                (PUNCTUATION, ","),
                (PUNCTUATION, "]"),
                (KEY, "os"),
                (PUNCTUATION, ":"),
                (PUNCTUATION, "{"),
                (KEY, "\"a\""),
                (PUNCTUATION, ":"),
                (LITERAL, "1"),
                (PUNCTUATION, ","),
                (KEY, "name"),
                (PUNCTUATION, ":"),
                (TEXT, "b, c"),
            ]
        );
    }

    #[test]
    fn a_mark_before_a_key_or_a_comment_leaves_it_its_color() {
        assert_eq!(
            parts("--- # deploy\n- &base name: v\n"),
            [
                (PUNCTUATION, "---"),
                (COMMENT, "# deploy"),
                (PUNCTUATION, "-"),
                (LITERAL, "&base"),
                (KEY, "name"),
                (PUNCTUATION, ":"),
                (TEXT, "v"),
            ]
        );
    }

    /// A script's own `#` and `:` are its text, up to the first line that is no deeper.
    #[test]
    fn a_block_text_is_one_text_until_a_line_is_no_deeper() {
        let colored = parts("- run: |\n    # why: x\n\n    make\n  shell: bash\n");
        assert_eq!(
            colored[2..],
            [
                (PUNCTUATION, ":"),
                (PUNCTUATION, "|"),
                (TEXT, "    # why: x"),
                (TEXT, "    make"),
                (KEY, "shell"),
                (PUNCTUATION, ":"),
                (TEXT, "bash"),
            ]
        );
    }

    /// What anyone may put into a pull request: nested past what a grammar's scanner holds, cut
    /// anywhere, or no YAML at all.
    #[test]
    fn odd_text_keeps_every_byte() {
        let mut nested = String::new();
        for depth in 0..400 {
            nested.push_str(&" ".repeat(depth));
            nested.push_str("k:\n");
        }

        for text in [
            &"- ".repeat(20_000),
            &"[".repeat(20_000),
            &"{a: ".repeat(20_000),
            &"\"".repeat(20_001),
            &nested,
            "\u{a0}\n\u{a0}: \u{a0}\n",
            "é: ü # ö\n- 'open\n\"a\\",
            ":\n: :\n-\n---\n|\n\t- x\r\ra: b\r",
            "{,]}:,",
        ] {
            parts(text);
        }
    }
}
