//! Placing lines of code that keep moving: a range of lines and the text they held, found
//! again in the file as it is now.
//!
//! A place is anchored by its snippet, the text of its lines when it was taken; its line
//! numbers are a hint. [`locate`] keeps it where its snippet still is, or moves it to the only
//! other copy of the snippet, or else finds nothing. A snippet found several times elsewhere
//! is not guessed: a short line such as `}` repeats, and the nearest copy is often the wrong
//! one. The snippet is all it knows of the lines, so it cannot tell copies apart: an edit
//! that moves another copy onto the old line numbers keeps the place there, on that copy, and
//! when the place's own lines are gone, the only copy left is taken as theirs. Notes and the
//! analysis's code references are placed this way (`notes.rs`, `analysis.rs`), and both are
//! on a [`Target`].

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
    // Fast path: check `last` directly via iterators without collecting every line into a `Vec`.
    if last.start >= 1 && last.start <= last.end {
        let wanted_len = last.end - last.start + 1;
        let mut snippet_lines = snippet.split('\n');
        let mut text_lines = text.lines().skip(last.start - 1);
        let mut matched = 0;
        let mut ok = true;
        for want in snippet_lines.by_ref() {
            if matched >= wanted_len || text_lines.next() != Some(want) {
                ok = false;
                break;
            }
            matched += 1;
        }
        if ok && matched == wanted_len && snippet_lines.next().is_none() {
            return Some(last);
        }
    }
    // `str::lines` drops `\r\n` and `\n` alike, as the highlighter does, so the line numbers
    // here are the ones the page shows.
    locate_lines(&text.lines().collect::<Vec<_>>(), snippet, last)
}

/// [`locate`] in a text already split into `lines`.
pub(crate) fn locate_lines(lines: &[&str], snippet: &str, last: LineRange) -> Option<LineRange> {
    // Fast path: when the snippet is still at `last`, no allocation or file scan is needed.
    if last.start >= 1
        && last.end <= lines.len()
        && lines[last.start - 1..last.end]
            .iter()
            .copied()
            .eq(snippet.split('\n'))
    {
        return Some(last);
    }

    let wanted: Vec<&str> = snippet.split('\n').collect();
    // Windows are compared only where the snippet's longest line is, the likeliest to be rare:
    // comparing every window costs the file's lines times the snippet's, 10^9 for a long
    // snippet of blank lines in a 20 MB file of them.
    let (pivot, pivot_line) = wanted
        .iter()
        .enumerate()
        .max_by_key(|(index, line)| (line.len(), std::cmp::Reverse(*index)))
        .expect("a split has at least one part");

    let mut found = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| *line == pivot_line)
        .filter_map(|(at, _)| at.checked_sub(pivot))
        .filter(|&index| lines.get(index..index + wanted.len()) == Some(wanted.as_slice()))
        .map(|index| LineRange {
            start: index + 1,
            end: index + wanted.len(),
        });

    let first = found.next()?;
    // If `last` had matched, the fast path above would already have returned it; so a second
    // match here is always ambiguous.
    if found.next().is_some() {
        return None;
    }
    Some(first)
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
