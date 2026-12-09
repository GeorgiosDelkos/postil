//! Placing lines of code that keep moving: a range of lines and the text they held, found
//! again in the file as it is now.
//!
//! A place is anchored by its snippet, the text of its lines when it was taken; its line
//! numbers are a hint. [`locate`] keeps it where its snippet still is, or moves it to the only
//! other copy of the snippet, or else finds nothing. A snippet found several times elsewhere
//! is not guessed: a short line such as `}` repeats, and the nearest copy is often the wrong
//! one. The snippet alone cannot tell copies apart: an edit that moves another copy onto the
//! old line numbers keeps the place there, on that copy, and when the place's own lines are
//! gone, the only copy left is taken as theirs. A note also keeps the lines around its snippet
//! ([`Context`]), which [`locate_in_context`] uses to tell its copies apart. Notes and the
//! analysis's code references are placed this way (`notes.rs`, `analysis.rs`), and both are on
//! a [`Target`]; a reference keeps no context.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::repo::PathKind;

/// What a note or a code reference is on.
pub(crate) enum Target {
    /// Lines of the file at the note's or reference's path.
    Lines {
        /// Where the snippet was found last.
        lines: LineRange,
        /// The text of the lines when the note or reference was made, without line endings,
        /// joined with `\n`.
        snippet: String,
    },
    /// The whole file or folder at the path.
    Path(PathKind),
}

impl Target {
    /// The target that `kind`, `lines` and `snippet` describe, as read from JSON: a target on
    /// lines has both fields and one on a file or folder neither, so a typo in a hand edit is
    /// refused instead of dropped. `noun` names what has the target in the message ("note").
    pub(crate) fn read(
        kind: TargetKind,
        lines: Option<LineRange>,
        snippet: Option<String>,
        noun: &str,
    ) -> Result<Self, String> {
        match (kind, lines, snippet) {
            (TargetKind::Lines, Some(lines), Some(snippet)) => Ok(Self::Lines { lines, snippet }),
            (TargetKind::Lines, _, _) => {
                Err(format!("a {noun} on lines needs `lines` and `snippet`"))
            }
            (TargetKind::File, None, None) => Ok(Self::Path(PathKind::File)),
            (TargetKind::Folder, None, None) => Ok(Self::Path(PathKind::Folder)),
            (TargetKind::File | TargetKind::Folder, _, _) => Err(format!(
                "a {noun} on a file or folder has no `lines` or `snippet`"
            )),
        }
    }

    /// Its `target` field as the files and the page write it.
    pub(crate) fn kind(&self) -> TargetKind {
        match self {
            Self::Lines { .. } => TargetKind::Lines,
            Self::Path(PathKind::File) => TargetKind::File,
            Self::Path(PathKind::Folder) => TargetKind::Folder,
        }
    }
}

/// A [`Target`]'s `target` field as the files and the page write it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TargetKind {
    /// The default for a note: absent before `review.json` version 4, where every note is on
    /// lines; the page leaves it out too.
    #[default]
    Lines,
    File,
    Folder,
}

/// Lines `start` to `end` of a file, 1-based and inclusive, with `1 <= start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawLineRange")]
pub(crate) struct LineRange {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// A [`LineRange`] before its bounds are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLineRange {
    start: usize,
    end: usize,
}

/// Where the lines of `snippet` are in `text`, given that they were last at `last`:
/// `last` itself when they are still there, otherwise the only place they are, otherwise
/// `None` (gone, or several places and no way to tell which). `snippet` is whole lines joined
/// by `\n`, with no `\r` and no newline at its end, as a note stores its snippet. It is not
/// normalized: a trailing `\n` asks for an empty line after the snippet.
pub(crate) fn locate(text: &str, snippet: &str, last: LineRange) -> Option<LineRange> {
    // Still at `last`, the common case: read only as far as it, with no file split.
    if is_at(text, snippet, last) {
        return Some(last);
    }
    // `str::lines` drops `\r\n` and `\n` alike, as the highlighter does, so the line numbers
    // here are the ones the page shows.
    locate_lines(&text.lines().collect::<Vec<_>>(), snippet, last)
}

/// Whether the lines of `snippet` are lines `range` of `text`, read only as far as them.
pub(crate) fn is_at(text: &str, snippet: &str, range: LineRange) -> bool {
    if range.start == 0 || range.start > range.end {
        return false;
    }
    let count = range.end - range.start + 1;
    snippet.split('\n').count() == count
        && text
            .lines()
            .skip(range.start - 1)
            .take(count)
            .eq(snippet.split('\n'))
}

/// [`is_at`] in a text already split into `lines`.
fn is_at_lines(lines: &[&str], snippet: &str, range: LineRange) -> bool {
    range.start >= 1
        && range.start <= range.end
        && range.end <= lines.len()
        && lines[range.start - 1..range.end]
            .iter()
            .copied()
            .eq(snippet.split('\n'))
}

/// How many lines above and below a note's snippet its [`Context`] keeps.
pub(crate) const CONTEXT_LINES: usize = 2;

/// The lines around a snippet when it was last placed: up to [`CONTEXT_LINES`] above it and
/// below it, fewer at the file's start or end. It tells apart copies of a snippet the snippet
/// alone cannot ([`locate_in_context`]). Like a snippet, it quotes code, so its `Debug` shows
/// only how many lines it holds.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Context {
    /// The lines just above the snippet, top first.
    pub(crate) before: Vec<String>,
    /// The lines just below it, top first.
    pub(crate) after: Vec<String>,
}

impl Context {
    /// The context of `range` in `lines`, which it must be within.
    pub(crate) fn around(lines: &[&str], range: LineRange) -> Self {
        let top = range.start - 1;
        let owned = |part: &[&str]| part.iter().map(|&line| line.to_owned()).collect();
        Self {
            before: owned(&lines[top.saturating_sub(CONTEXT_LINES)..top]),
            after: owned(&lines[range.end..lines.len().min(range.end + CONTEXT_LINES)]),
        }
    }

    /// The context of `range` in `text`, read only as far as the lines below it; `None` when
    /// `range` is not within `text`.
    pub(crate) fn around_text(text: &str, range: LineRange) -> Option<Self> {
        let first = (range.start - 1).saturating_sub(CONTEXT_LINES);
        let window: Vec<&str> = text
            .lines()
            .skip(first)
            .take(range.end + CONTEXT_LINES - first)
            .collect();
        let shifted = LineRange {
            start: range.start - first,
            end: range.end - first,
        };
        (shifted.end <= window.len()).then(|| Self::around(&window, shifted))
    }

    /// How many of its sides hold lines: a side at the file's start or end holds none, and
    /// tells nothing.
    fn sides(&self) -> usize {
        usize::from(!self.before.is_empty()) + usize::from(!self.after.is_empty())
    }

    /// Whether `now`, the context of the snippet's lines where it is now, would keep it there
    /// as [`locate_in_context`] does: one side of this context that holds lines is around it
    /// still, or no side holds any.
    pub(crate) fn agrees(&self, now: &Self) -> bool {
        let above = !self.before.is_empty() && now.before.ends_with(&self.before);
        let below = !self.after.is_empty() && now.after.starts_with(&self.after);
        self.sides() == 0 || above || below
    }

    /// How many of its sides that hold lines are just above and below `range` in `lines`.
    fn sides_at(&self, lines: &[&str], range: LineRange) -> usize {
        let top = range.start - 1;
        let above = top
            .checked_sub(self.before.len())
            .and_then(|from| lines.get(from..top));
        let below = lines.get(range.end..range.end + self.after.len());
        let same = |side: &[String], there: Option<&[&str]>| {
            !side.is_empty() && there.is_some_and(|there| side.iter().eq(there.iter()))
        };
        usize::from(same(&self.before, above)) + usize::from(same(&self.after, below))
    }
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("before", &self.before.len())
            .field("after", &self.after.len())
            .finish()
    }
}

/// [`locate_lines`], with the lines that were around the snippet to tell its copies apart:
///
/// - Still at `last`, it stays there, unless neither side of `context` is around it there:
///   another copy was moved onto the note's lines. It then moves to the one other copy with
///   the most sides of `context` around it, at least one, and stays when there is none, or
///   several with as many.
/// - Gone from `last`, it moves to its only copy, or else to the one copy with the most sides
///   of `context` around it, at least one. Several copies with as many, or none, find nothing.
///
/// A copy is never taken for its context alone where the snippet would keep the note: the
/// context is as old as the last write, and code around a note changes more often than the
/// note's own lines.
pub(crate) fn locate_in_context(
    lines: &[&str],
    snippet: &str,
    last: LineRange,
    context: Option<&Context>,
) -> Option<LineRange> {
    let Some(context) = context.filter(|context| context.sides() > 0) else {
        return locate_lines(lines, snippet, last);
    };
    let at_last = is_at_lines(lines, snippet, last);
    if at_last && context.sides_at(lines, last) > 0 {
        return Some(last);
    }
    // At `last`, it has none of its context around it: it is not its own copy.
    let others: Vec<LineRange> = copies(lines, snippet)
        .filter(|&copy| copy != last)
        .collect();
    if !at_last && let [only] = others.as_slice() {
        return Some(*only);
    }
    let scored: Vec<(usize, LineRange)> = others
        .iter()
        .map(|&copy| (context.sides_at(lines, copy), copy))
        .collect();
    let best = scored.iter().map(|&(sides, _)| sides).max().unwrap_or(0);
    let mut winners = scored.iter().filter(|&&(sides, _)| sides == best);
    match (best, winners.next(), winners.next()) {
        (1.., Some(&(_, copy)), None) => Some(copy),
        _ => at_last.then_some(last),
    }
}

/// [`locate`] in a text already split into `lines`.
pub(crate) fn locate_lines(lines: &[&str], snippet: &str, last: LineRange) -> Option<LineRange> {
    // Fast path: when the snippet is still at `last`, no allocation or file scan is needed.
    if is_at_lines(lines, snippet, last) {
        return Some(last);
    }

    let mut found = copies(lines, snippet);
    let first = found.next()?;
    // If `last` had matched, the fast path above would already have returned it; so a second
    // match here is always ambiguous.
    if found.next().is_some() {
        return None;
    }
    Some(first)
}

/// Every place in `lines` that holds `snippet`, top first.
fn copies<'a>(lines: &'a [&'a str], snippet: &'a str) -> impl Iterator<Item = LineRange> + 'a {
    let wanted: Vec<&str> = snippet.split('\n').collect();
    // Windows are compared only where the snippet's longest line is, the likeliest to be rare:
    // comparing every window costs the file's lines times the snippet's, 10^9 for a long
    // snippet of blank lines in a 20 MB file of them.
    let (pivot, pivot_line) = wanted
        .iter()
        .enumerate()
        .max_by_key(|(index, line)| (line.len(), std::cmp::Reverse(*index)))
        .expect("a split has at least one part");

    let (pivot, pivot_line, count) = (pivot, *pivot_line, wanted.len());
    lines
        .iter()
        .enumerate()
        .filter(move |(_, line)| **line == pivot_line)
        .filter_map(move |(at, _)| at.checked_sub(pivot))
        .filter(move |&index| lines.get(index..index + wanted.len()) == Some(wanted.as_slice()))
        .map(move |index| LineRange {
            start: index + 1,
            end: index + count,
        })
}

impl TryFrom<RawLineRange> for LineRange {
    type Error = String;

    fn try_from(raw: RawLineRange) -> Result<Self, Self::Error> {
        let RawLineRange { start, end } = raw;
        if start == 0 || start > end {
            return Err(format!(
                "lines {start}-{end}: lines are 1-based and start must not be after end"
            ));
        }
        Ok(Self { start, end })
    }
}

// The lines, never the snippet: a snippet quotes code that is not meant to leave the machine,
// and Debug output ends up in logs.
impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lines { lines, .. } => f
                .debug_struct("Lines")
                .field("lines", lines)
                .finish_non_exhaustive(),
            Self::Path(kind) => f.debug_tuple("Path").field(kind).finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(start: usize, end: usize) -> LineRange {
        LineRange { start, end }
    }

    #[test]
    fn snippet_moves_with_every_insertion_and_deletion_around_it() {
        // Ten distinct lines with a note on lines 4 to 6. Every way to insert one or three
        // lines, and every way to delete one line, is checked against where the snippet
        // must end up.
        let original: Vec<String> = (1..=10).map(|n| format!("line {n}")).collect();
        let snippet = original[3..6].join("\n");

        for count in [1, 3] {
            for at in 0..=original.len() {
                let mut lines = original.clone();
                for _ in 0..count {
                    lines.insert(at, "new".to_owned());
                }
                let expected = if at <= 3 {
                    Some(range(4 + count, 6 + count))
                } else if at < 6 {
                    None
                } else {
                    Some(range(4, 6))
                };
                let text = lines.join("\n");
                let found = locate(&text, &snippet, range(4, 6));
                assert_eq!(found, expected, "{count} at {at}");
            }
        }

        for at in 0..original.len() {
            let mut lines = original.clone();
            lines.remove(at);
            let expected = match at {
                0..=2 => Some(range(3, 5)),
                3..=5 => None,
                _ => Some(range(4, 6)),
            };
            let found = locate(&lines.join("\n"), &snippet, range(4, 6));
            assert_eq!(found, expected, "{at}");
        }
    }

    #[test]
    fn a_repeated_snippet_stays_where_a_copy_is_or_is_lost_but_is_not_guessed_elsewhere() {
        // `}` is on lines 2, 4, and 8.
        let text = "a\n}\nb\n}\nc\nd\ne\n}\n";
        assert_eq!(locate(text, "}", range(4, 4)), Some(range(4, 4)));
        assert_eq!(locate(text, "}", range(8, 8)), Some(range(8, 8)));
        // The note was on the `}` that is now on line 4 or 8 after lines moved: no way to
        // tell which, and the nearest copy (line 4) is the wrong one when two lines were
        // inserted above line 6.
        assert_eq!(locate(text, "}", range(6, 6)), None);
        // One copy left: it is the note's, wherever it moved.
        assert_eq!(locate("x\n}\n", "}", range(6, 6)), Some(range(2, 2)));
    }

    #[test]
    fn a_moved_snippet_is_found_by_its_longest_line_wherever_that_line_falls() {
        // The longest line is the snippet's last, its first, its middle, or one of two of
        // equal length (`ab`, `cd`).
        let text = "q\nshort\nthe longest line\nend\nz\n";
        for (snippet, at) in [
            ("short\nthe longest line", range(2, 3)),
            ("the longest line\nend", range(3, 4)),
            ("short\nthe longest line\nend", range(2, 4)),
        ] {
            assert_eq!(
                locate(text, snippet, range(10, 12)),
                Some(at),
                "{snippet:?}"
            );
        }
        assert_eq!(
            locate("x\nab\ncd\n", "ab\ncd", range(7, 8)),
            Some(range(2, 3))
        );
        // The longest line where the snippet cannot start (too near the top), and copies that
        // overlap: no single copy.
        assert_eq!(locate("long line\nb\n", "a\nlong line", range(5, 6)), None);
        assert_eq!(locate("a\na\na\n", "a\na", range(7, 8)), None);
        // At the end of the file, the window ends with its last line.
        assert_eq!(
            locate("x\ny\nlong\n", "y\nlong", range(5, 6)),
            Some(range(2, 3))
        );
        assert_eq!(locate("x\ny\nlong\n", "y\nlong\nmore", range(5, 7)), None);
    }

    /// A long snippet of blank lines with one line of text, in a large file of blank lines:
    /// windows are compared only where that line is, not at each of the file's lines.
    #[test]
    fn a_long_snippet_in_a_file_of_its_lines_is_looked_for_in_one_pass() {
        let snippet = format!("{}x", "\n".repeat(1_000));
        let text = "\n".repeat(1_000_000);
        let started = std::time::Instant::now();
        assert_eq!(locate(&text, &snippet, range(5, 1_005)), None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    fn context(before: &[&str], after: &[&str]) -> Context {
        let owned = |side: &[&str]| side.iter().map(|&line| line.to_owned()).collect();
        Context {
            before: owned(before),
            after: owned(after),
        }
    }

    fn split(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn a_context_holds_up_to_two_lines_each_side_and_fewer_at_the_file_s_ends() {
        let lines = split("a\nb\nc\nd\ne\nf\n");
        assert_eq!(
            Context::around(&lines, range(3, 4)),
            context(&["a", "b"], &["e", "f"])
        );
        assert_eq!(
            Context::around(&lines, range(1, 1)),
            context(&[], &["b", "c"])
        );
        assert_eq!(
            Context::around(&lines, range(6, 6)),
            context(&["d", "e"], &[])
        );
        // Read from the text only as far as the lines below.
        let text = "a\nb\nc\nd\ne\nf\n";
        for at in [range(1, 1), range(2, 3), range(5, 6), range(6, 6)] {
            assert_eq!(
                Context::around_text(text, at),
                Some(Context::around(&lines, at)),
                "{at:?}"
            );
        }
        assert_eq!(Context::around_text(text, range(6, 7)), None);
        // Lines are never shown by Debug.
        assert_eq!(
            format!("{:?}", context(&["secret"], &[])),
            "Context { before: 1, after: 0 }"
        );
    }

    #[test]
    fn a_context_agrees_while_one_side_of_it_is_still_around() {
        let was = context(&["a", "b"], &["e", "f"]);
        assert!(was.agrees(&context(&["a", "b"], &["x", "y"])));
        assert!(was.agrees(&context(&["x", "y"], &["e", "f", "g"][..2])));
        assert!(!was.agrees(&context(&["x", "b"], &["e", "y"])));
        // Near the top of the file then: the lines it had are the ones just above now.
        let top = context(&["b"], &["e"]);
        assert!(top.agrees(&context(&["a", "b"], &["x"])));
        // A side with no lines tells nothing, and a context with none agrees with any.
        assert!(!context(&[], &["e"]).agrees(&context(&[], &["x"])));
        assert!(context(&[], &[]).agrees(&context(&["x"], &["y"])));
    }

    /// Two functions ending in `}`: the note is on `a`'s, whose context it keeps.
    const TWO: &str = "fn a() {\n    a();\n}\n\nfn b() {\n    b();\n}\n";

    fn on_a() -> Context {
        context(&["fn a() {", "    a();"], &["", "fn b() {"])
    }

    #[test]
    fn another_copy_moved_onto_the_note_s_lines_is_told_apart_by_the_context() {
        // `b` moved above `a`: `b`'s `}` is on line 3 now, where `a`'s was.
        let moved = "fn b() {\n    b();\n}\n\nfn a() {\n    a();\n}\n\nfn b() {\n";
        let lines = split(moved);
        assert_eq!(
            locate_in_context(&lines, "}", range(3, 3), Some(&on_a())),
            Some(range(7, 7))
        );
        // The snippet alone keeps it on `b`'s.
        assert_eq!(locate_lines(&lines, "}", range(3, 3)), Some(range(3, 3)));
        // `a` last in the file now, with nothing below it: one side of its context is enough.
        let at_end = split("fn b() {\n    b();\n}\n\nfn a() {\n    a();\n}\n");
        assert_eq!(
            locate_in_context(&at_end, "}", range(3, 3), Some(&on_a())),
            Some(range(7, 7))
        );
        // Two other copies with as much of it: it stays, as the snippet alone would keep it.
        let two_others = split("x\n}\ny\nfn a() {\n    a();\n}\nfn a() {\n    a();\n}\n");
        assert_eq!(
            locate_in_context(&two_others, "}", range(2, 2), Some(&on_a())),
            Some(range(2, 2))
        );
        // Still `a`'s where it was: kept, though another copy has both sides too.
        let twice = split("fn a() {\n    a();\n}\n\nfn b() {\nfn a() {\n    a();\n}\n\nfn b() {\n");
        assert_eq!(
            locate_in_context(&twice, "}", range(3, 3), Some(&on_a())),
            Some(range(3, 3))
        );
        // One side of its context still around it: kept, as code near a note changes often.
        let edited = split("fn a() {\n    a();\n}\n// new\nfn b() {\n    b();\n}\n");
        assert_eq!(
            locate_in_context(&edited, "}", range(3, 3), Some(&on_a())),
            Some(range(3, 3))
        );
    }

    #[test]
    fn a_snippet_gone_from_its_lines_goes_to_the_copy_with_the_most_of_its_context() {
        // Two lines inserted above: copies of `}` on lines 5 and 9, neither at line 3.
        let text = format!("x\ny\n{TWO}");
        let lines = split(&text);
        assert_eq!(locate_lines(&lines, "}", range(3, 3)), None);
        assert_eq!(
            locate_in_context(&lines, "}", range(3, 3), Some(&on_a())),
            Some(range(5, 5))
        );
        // Only the line above it kept: still the one copy with a side of its context.
        let text = "x\ny\nfn a() {\n    a();\n}\n// moved\n\nfn b() {\n    b();\n}\n";
        assert_eq!(
            locate_in_context(&split(text), "}", range(3, 3), Some(&on_a())),
            Some(range(5, 5))
        );
        // Neither copy has any of it, or both as much: not guessed.
        let text = "x\n}\ny\nz\n}\nw\n";
        assert_eq!(
            locate_in_context(&split(text), "}", range(9, 9), Some(&on_a())),
            None
        );
        let text = format!("{TWO}{TWO}");
        assert_eq!(
            locate_in_context(&split(&text), "}", range(20, 20), Some(&on_a())),
            None
        );
        // One copy left: taken whatever its context, as without one.
        assert_eq!(
            locate_in_context(&split("q\n}\n"), "}", range(3, 3), Some(&on_a())),
            Some(range(2, 2))
        );
        // A context with no lines places as the snippet alone does.
        assert_eq!(
            locate_in_context(&lines, "}", range(3, 3), Some(&context(&[], &[]))),
            None
        );
    }

    #[test]
    fn snippet_matches_whole_lines_only_and_ignores_line_endings() {
        assert_eq!(locate("ab\nb\n", "b", range(1, 1)), Some(range(2, 2)));
        assert_eq!(locate("ab\n", "b", range(1, 1)), None);
        let crlf = "a\r\nb\r\nc\r\n";
        assert_eq!(locate(crlf, "b\nc", range(1, 2)), Some(range(2, 3)));
        assert_eq!(
            locate("a\n", "a\nb", range(1, 2)),
            None,
            "longer than the file"
        );
    }
}
