//! A pull request's diff as a prompt gives it: whole, or its start with the files left out named.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::github::diff_header_path;
use crate::review::one_line;
use crate::standards::fence_for;

/// Cap on inline diff bytes inside a PR review prompt so huge diffs stay within context limits;
/// the agent has the full read-only worktree to read any file in full.
pub(super) const MAX_PROMPT_DIFF_BYTES: usize = 48 * 1024;

/// How many of the files left out of a prompt are named. The others are counted.
const NAMED: usize = 100;

/// The files whose changes a prompt's diff does not give, or not in full: those past
/// [`MAX_PROMPT_DIFF_BYTES`]. Kept with the pipeline, for the page to say that its review read a
/// part of the diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeftOut {
    /// The first of them, in the diff's order, at most [`NAMED`].
    pub(crate) files: Vec<String>,
    /// How many more there are.
    pub(crate) more: usize,
}

impl LeftOut {
    /// What a prompt leaves out of `diff`; `None` when it gives all of it.
    pub(crate) fn of(diff: &str) -> Option<Self> {
        let cut = cut_of(diff)?;
        // Nothing else starts a line so: a hunk's lines each start with their sign.
        let starts: Vec<usize> = diff
            .match_indices("diff --git ")
            .map(|(at, _)| at)
            .filter(|&at| at == 0 || diff.as_bytes()[at - 1] == b'\n')
            .collect();
        let ends = starts.iter().skip(1).copied().chain([diff.len()]);
        let mut files: Vec<String> = starts
            .iter()
            .zip(ends)
            .filter(|&(_, end)| end > cut)
            .map(|(&start, end)| changed_file(&diff[start..end]))
            .collect();
        let more = files.len().saturating_sub(NAMED);
        files.truncate(NAMED);

        Some(Self { files, more })
    }
}

/// Where a prompt cuts `diff`; `None` when it gives all of it.
fn cut_of(diff: &str) -> Option<usize> {
    (diff.len() > MAX_PROMPT_DIFF_BYTES).then(|| diff.floor_char_boundary(MAX_PROMPT_DIFF_BYTES))
}

/// The file `section`, one file's part of a diff, changes, on one line: by its new name, and by
/// its old one when it is deleted.
fn changed_file(section: &str) -> String {
    let headers = || section.lines().take_while(|line| !line.starts_with("@@ "));
    let named = |start: &str, prefix: &str| {
        headers()
            .find_map(|line| line.strip_prefix(start))
            .map(str::trim_end)
            .filter(|name| *name != "/dev/null")
            .map(|name| diff_header_path(name, prefix))
    };

    let path = named("+++ ", "b/")
        .or_else(|| named("--- ", "a/"))
        .or_else(|| named("rename to ", ""))
        .or_else(|| named("copy to ", ""))
        .unwrap_or_else(|| {
            // A binary file, or a change of mode alone: both names on the first line, the same.
            let both = section.lines().next().unwrap_or_default();
            let both = both.trim_start_matches("diff --git ");
            let new = both.get(both.len() / 2 + 1..).unwrap_or(both);

            diff_header_path(new, "b/")
        });

    one_line(&path)
}

/// Writes `diff`, a pull request's, to a prompt: at most [`MAX_PROMPT_DIFF_BYTES`] of it, then the
/// files left out by name, all inside the fence, as the pull request chose the names too.
pub(super) fn write(text: &mut String, diff: &str) {
    let mut given = diff.trim_end().to_owned();
    if let (Some(cut), Some(left_out)) = (cut_of(diff), LeftOut::of(diff)) {
        given.truncate(cut);
        write!(
            given,
            "\n... (diff truncated from {} bytes. The changes of these files are missing above, in \
             whole or in part: read the files in this worktree, and name in your reply any you did \
             not read)",
            diff.len()
        )
        .expect("writing to String cannot fail");
        for file in &left_out.files {
            write!(given, "\n- {file}").expect("writing to String cannot fail");
        }

        if left_out.more > 0 {
            write!(given, "\n- and {} more", left_out.more).expect("writing to String cannot fail");
        }
    }

    let fence = fence_for(&given);
    writeln!(text, "Pull request diff:\n{fence}diff\n{given}\n{fence}\n")
        .expect("writing to String cannot fail");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file's part of a diff, with `bytes` of added text.
    fn part(headers: &str, bytes: usize) -> String {
        format!("{headers}@@ -0,0 +1 @@\n+{}\n", "x".repeat(bytes))
    }

    #[test]
    fn the_files_past_the_cut_are_named_and_a_whole_diff_leaves_none() {
        let first = part(
            "diff --git a/one.rs b/one.rs\n--- a/one.rs\n+++ b/one.rs\n",
            30_000,
        );
        assert_eq!(LeftOut::of(&first), None);

        let rest = [
            // Cut in its middle, and with a line that only looks like a header.
            part(
                "diff --git a/two.rs b/two.rs\n--- a/two.rs\n+++ b/two.rs\n",
                30_000,
            ) + "+diff --git a/no b/no\n",
            part(
                "diff --git a/gone.rs b/gone.rs\n--- a/gone.rs\n+++ /dev/null\n",
                1,
            ),
            "diff --git a/old name b/new name\nrename from old name\nrename to new name\n".into(),
            "diff --git a/a b.png b/a b.png\nBinary files a/a b.png and b/a b.png differ\n".into(),
            part(
                "diff --git \"a/sp\\303\\251c\" \"b/sp\\303\\251c\"\n--- /dev/null\n+++ \"b/sp\\303\\251c\"\n",
                1,
            ),
        ];
        let left_out = LeftOut::of(&format!("{first}{}", rest.concat())).unwrap();
        assert_eq!(
            left_out.files,
            ["two.rs", "gone.rs", "new name", "a b.png", "spéc"]
        );
        assert_eq!(left_out.more, 0);
    }

    #[test]
    fn past_the_most_named_the_others_are_counted_and_the_prompt_says_both() {
        let file = |n: usize| part(&format!("diff --git a/f{n} b/f{n}\n+++ b/f{n}\n"), 1);
        let many: String = (0..NAMED + 3).map(file).collect();
        let diff = format!(
            "{}{many}",
            part("diff --git a/big b/big\n+++ b/big\n", MAX_PROMPT_DIFF_BYTES)
        );
        let left_out = LeftOut::of(&diff).unwrap();
        assert_eq!((left_out.files.len(), left_out.more), (NAMED, 4));
        assert_eq!(left_out.files[..2], ["big", "f0"]);

        let mut prompt = String::new();
        write(&mut prompt, &diff);
        assert!(prompt.contains("in whole or in part"), "{prompt}");
        assert!(prompt.contains("\n- f0\n- f1\n"), "{prompt}");
        assert!(prompt.ends_with("\n- and 4 more\n```\n\n"), "{prompt}");
    }
}
