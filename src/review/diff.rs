//! A line diff of one edit, as the reviewers read it: hunks of changed lines with a few lines
//! of context, in the unified format (`@@ -a,b +c,d @@`).
//!
//! An agent reports each edit as the text it replaced and the text that replaced it. Some send
//! the snippet they changed, others the whole file, on every edit: quoted whole, eight edits
//! of a 30 KB file made a 253 KB review prompt, past what one agent reads, which then lost the
//! findings at its end (2026-12-09, issue #80's pipeline). A diff is as long as the change.
//!
//! The common lines at both ends are taken off first, which leaves one region for an edit that
//! changed one place, the usual case, whatever the file's size. The rest is matched line by
//! line through a longest common subsequence when it is small enough ([`MAX_CELLS`]), and is
//! otherwise all removed and all added: longer than the shortest diff, never wrong.

use std::fmt::Write as _;
use std::ops::Range;

/// The lines of context around each change, as `git diff` shows by default.
const CONTEXT: usize = 3;

/// The most cells the longest-common-subsequence table may have, 4 MB of `u32`: the region
/// left after the common ends is matched only when its two sides multiply to no more.
const MAX_CELLS: usize = 1 << 20;

/// One line of the diff: kept, removed from `before`, or added from `after`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Keep,
    Remove,
    Add,
}

/// The unified diff from `before` to `after`, without file headers: each hunk's `@@` line, then
/// its lines marked ` `, `-` or `+`, each ending in a line break. Empty when the two are equal.
/// Line numbers count from 1 at the start of each text.
pub(crate) fn unified(before: &str, after: &str) -> String {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let ops = ops(&old, &new);
    let mut text = String::new();
    // The lines of each side before the next hunk, counted on from the last one's start: a
    // whole file's diff of many hunks walks its edit script once.
    let (mut counted, mut old_before, mut new_before) = (0, 0, 0);
    for hunk in hunks(&ops) {
        for op in &ops[counted..hunk.start] {
            old_before += usize::from(*op != Op::Add);
            new_before += usize::from(*op != Op::Remove);
        }
        counted = hunk.start;
        write_hunk(&mut text, &ops[hunk], (old_before, new_before), &old, &new);
    }

    text
}

/// The edit script from `old` to `new`, in order: every line of each once.
fn ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_mid, new_mid) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );

    let mut ops = vec![Op::Keep; prefix];
    ops.extend(middle(old_mid, new_mid));
    ops.extend(std::iter::repeat_n(Op::Keep, suffix));

    ops
}

/// The edit script of the region between the common ends: matched through a longest common
/// subsequence when its table fits in [`MAX_CELLS`], otherwise every old line removed and every
/// new one added.
fn middle(old: &[&str], new: &[&str]) -> Vec<Op> {
    let (n, m) = (old.len(), new.len());
    if n == 0 || m == 0 || (n + 1).saturating_mul(m + 1) > MAX_CELLS {
        let mut ops = vec![Op::Remove; n];
        ops.extend(std::iter::repeat_n(Op::Add, m));

        return ops;
    }

    // `table[i * (m + 1) + j]`: the length of the longest common subsequence of `old[i..]`
    // and `new[j..]`.
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if old[i] == new[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }

    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i] == new[j] {
            ops.push(Op::Keep);
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            ops.push(Op::Remove);
            i += 1;
        } else {
            ops.push(Op::Add);
            j += 1;
        }
    }

    ops.extend(std::iter::repeat_n(Op::Remove, n - i));
    ops.extend(std::iter::repeat_n(Op::Add, m - j));

    ops
}

/// The ranges of `ops` each hunk shows: every change with up to [`CONTEXT`] kept lines on each
/// side, two changes whose context would meet or touch sharing one hunk.
fn hunks(ops: &[Op]) -> Vec<Range<usize>> {
    let mut hunks: Vec<Range<usize>> = Vec::new();
    for (at, op) in ops.iter().enumerate() {
        if *op == Op::Keep {
            continue;
        }

        let start = at.saturating_sub(CONTEXT);
        let end = (at + 1 + CONTEXT).min(ops.len());
        match hunks.last_mut() {
            Some(last) if start <= last.end => last.end = end,
            _ => hunks.push(start..end),
        }
    }
    hunks
}

/// Writes the hunk that shows `shown`, after `before`'s lines of the old and the new side
/// (its first line's numbers, less one): its header, then its lines.
fn write_hunk(
    text: &mut String,
    shown: &[Op],
    (old_before, new_before): (usize, usize),
    old: &[&str],
    new: &[&str],
) {
    let old_count = shown.iter().filter(|op| **op != Op::Add).count();
    let new_count = shown.iter().filter(|op| **op != Op::Remove).count();

    // As `diff -u` numbers an empty side: the line before it, 0 at the top.
    let first = |before: usize, count: usize| if count == 0 { before } else { before + 1 };
    writeln!(
        text,
        "@@ -{},{old_count} +{},{new_count} @@",
        first(old_before, old_count),
        first(new_before, new_count)
    )
    .expect("writing to a String cannot fail");

    let (mut i, mut j) = (old_before, new_before);
    for op in shown {
        let (mark, line) = match op {
            Op::Keep => {
                i += 1;
                j += 1;
                (' ', old[i - 1])
            }
            Op::Remove => {
                i += 1;
                ('-', old[i - 1])
            }
            Op::Add => {
                j += 1;
                ('+', new[j - 1])
            }
        };
        writeln!(text, "{mark}{line}").expect("writing to a String cannot fail");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_texts_have_no_diff() {
        assert_eq!(unified("a\nb\n", "a\nb\n"), "");
        assert_eq!(unified("", ""), "");
    }

    #[test]
    fn a_changed_line_shows_with_its_context() {
        let before = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let after = "1\n2\n3\n4\nfive\n6\n7\n8\n9\n";
        assert_eq!(
            unified(before, after),
            "@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
        );
    }

    #[test]
    fn a_new_text_and_a_removed_one_are_all_added_or_all_removed() {
        assert_eq!(unified("", "a\nb\n"), "@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!(unified("a\nb\n", ""), "@@ -1,2 +0,0 @@\n-a\n-b\n");
    }

    #[test]
    fn changes_far_apart_are_two_hunks_and_near_ones_share_one() {
        let lines: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
        let before = lines.join("\n") + "\n";
        let mut far = lines.clone();
        far[1] = "two".to_owned();
        far[18] = "nineteen".to_owned();

        let diff = unified(&before, &(far.join("\n") + "\n"));
        assert_eq!(diff.matches("@@ -").count(), 2, "{diff}");
        assert!(
            diff.starts_with("@@ -1,5 +1,5 @@\n 1\n-2\n+two\n"),
            "{diff}"
        );
        assert!(diff.contains("@@ -16,5 +16,5 @@\n"), "{diff}");

        let mut near = lines;
        near[1] = "two".to_owned();
        near[7] = "eight".to_owned();

        let diff = unified(&before, &(near.join("\n") + "\n"));
        assert_eq!(diff.matches("@@ -").count(), 1, "{diff}");
        assert!(diff.starts_with("@@ -1,11 +1,11 @@\n"), "{diff}");
    }

    #[test]
    fn lines_in_the_middle_are_matched_where_they_moved() {
        let diff = unified("a\nx\nb\nc\n", "a\nb\ny\nc\n");
        assert_eq!(diff, "@@ -1,4 +1,4 @@\n a\n-x\n b\n+y\n c\n");
    }

    /// A whole file sent on each edit diffs to the change alone, however large the file.
    #[test]
    fn a_whole_large_file_diffs_to_its_change() {
        let before = (0..20_000)
            .map(|n| format!("line {n}\n"))
            .collect::<Vec<_>>()
            .concat();
        let after = before.replace("line 10000\n", "line ten thousand\n");
        let diff = unified(&before, &after);
        assert_eq!(
            diff,
            "@@ -9998,7 +9998,7 @@\n line 9997\n line 9998\n line 9999\n-line 10000\n\
             +line ten thousand\n line 10001\n line 10002\n line 10003\n"
        );
    }

    /// A region too large to match line by line is removed and added whole: still a diff
    /// that turns one text into the other.
    #[test]
    fn a_region_past_the_table_limit_is_replaced_whole() {
        let before = (0..1_500)
            .map(|n| format!("a{n}\n"))
            .collect::<Vec<_>>()
            .concat();

        let after = (0..1_500)
            .map(|n| format!("b{n}\n"))
            .collect::<Vec<_>>()
            .concat();
        let diff = unified(&before, &after);
        assert!(
            diff.starts_with("@@ -1,1500 +1,1500 @@\n-a0\n"),
            "{}",
            &diff[..40]
        );
        assert_eq!(
            diff.lines().filter(|line| line.starts_with('-')).count(),
            1_500
        );
        assert_eq!(
            diff.lines().filter(|line| line.starts_with('+')).count(),
            1_500
        );
    }
}
