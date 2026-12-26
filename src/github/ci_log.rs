//! The log of a failed CI job, as a reader or an agent needs it: what led to the failure, without
//! what GitHub Actions adds around it.

use crate::hub::eval::strip_ansi_escapes;

/// What stands for the start of a log that was left out.
pub(super) const CUT: &str = "... (log truncated) ...\n";

/// What GitHub Actions starts the line with that says a step failed.
const ERROR: &str = "##[error]";

/// The lines of one job, by its name; empty in the log of a job read alone.
struct Job<'a> {
    name: &'a str,
    lines: Vec<String>,
}

/// The log `raw`, as `gh run view --log-failed` prints it or as the API sends one job's, within
/// about `most` bytes. Each job ends at its last error: the runner cleans up after it, and that
/// is all the end of the log holds. Without the time of each line and the job's name on it, which
/// heads the job's part when there are several. Of a log too long the end is kept, each job
/// having its share: the last one often only says that another failed.
pub(super) fn readable(raw: &str, most: usize) -> String {
    let mut jobs: Vec<Job<'_>> = Vec::new();
    for line in raw.lines() {
        let (name, text) = match line.splitn(3, '\t').collect::<Vec<_>>()[..] {
            [name, _step, text] if after_stamp(text).is_some() => (Some(name), text),
            _ => (None, line),
        };
        let at = name.map_or(jobs.len().checked_sub(1), |name| {
            jobs.iter().position(|job| job.name == name)
        });
        let at = at.unwrap_or_else(|| {
            jobs.push(Job {
                name: name.unwrap_or_default(),
                lines: Vec::new(),
            });

            jobs.len() - 1
        });

        let text = after_stamp(text).unwrap_or(text);
        if text != "##[endgroup]" {
            let text = text.strip_prefix("##[group]").unwrap_or(text);
            jobs[at].lines.push(without_colors(text));
        }
    }

    // The rest of a line whose start was not kept, before the first whole one.
    if jobs.len() > 1 && jobs[0].name.is_empty() {
        jobs.remove(0);
    }

    let is_alone = jobs.len() == 1;
    let parts: Vec<String> = jobs
        .iter()
        .map(|job| {
            let text = to_its_error(&job.lines);
            if is_alone {
                text
            } else {
                format!("== {} ==\n{text}", job.name)
            }
        })
        .collect();

    // What a short part does not use is shared among the longer ones.
    let mut by_size: Vec<usize> = (0..parts.len()).collect();
    by_size.sort_by_key(|&at| parts[at].len());
    let mut shares = vec![0; parts.len()];
    let mut left = most;
    for (done, &at) in by_size.iter().enumerate() {
        shares[at] = parts[at].len().min(left / (parts.len() - done));
        left -= shares[at];
    }

    let cut = |(part, share): (&String, usize)| {
        if part.len() <= share {
            return part.clone();
        }

        let start = part.ceil_char_boundary(part.len() - share);
        let heading = part.lines().next().filter(|_| !is_alone);
        let heading = heading.map_or_else(String::new, |heading| format!("{heading}\n"));

        format!("{heading}{CUT}{}", &part[start..])
    };

    parts.iter().zip(shares).map(cut).collect()
}

/// `text` without the codes that color it in a terminal, which `gh` writes out as `^[[31m`.
fn without_colors(text: &str) -> String {
    let mut parts = text.split("^[[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        if let Some(rest) = code.strip_prefix(['m', 'K']) {
            plain.push_str(rest);
        } else {
            plain.push_str("^[[");
            plain.push_str(part);
        }
    }

    strip_ansi_escapes(&plain)
}

/// `lines` up to the last that says a step failed, or all of them when none does, with one blank
/// line at most between two others.
fn to_its_error(lines: &[String]) -> String {
    let end = lines
        .iter()
        .rposition(|line| line.starts_with(ERROR))
        .map_or(lines.len(), |at| at + 1);
    let mut text = String::new();
    let mut is_after_blank = true;
    for line in &lines[..end] {
        let is_blank = line.trim().is_empty();
        if !(is_blank && is_after_blank) {
            text.push_str(line.trim_end());
            text.push('\n');
        }

        is_after_blank = is_blank;
    }

    text
}

/// What follows the time GitHub Actions starts the line `text` with
/// (`2026-12-26T08:03:13.9313190Z `), or `None` for a line without one.
fn after_stamp(text: &str) -> Option<&str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (stamp, rest) = text.split_once(' ').unwrap_or((text, ""));
    let is_stamp = stamp.len() >= 20
        && stamp.ends_with('Z')
        && stamp.as_bytes()[10] == b'T'
        && stamp.as_bytes()[..4].iter().all(u8::is_ascii_digit);

    is_stamp.then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2026-12-26T08:03:13.9313190Z";

    #[test]
    fn a_job_s_log_ends_at_its_error_not_at_the_cleanup_after_it() {
        let raw = format!(
            "\u{feff}{AT} ##[group]Run cargo test\n{AT} ##[endgroup]\n{AT} \n{AT} \n\
             {AT} \x1b[31mtest a ... FAILED\x1b[0m\n{AT} ##[error]Process completed with exit \
             code 101.\n{AT} Post job cleanup.\n{AT} Cleaning up orphan processes\n"
        );

        assert_eq!(
            readable(&raw, 1000),
            "Run cargo test\n\ntest a ... FAILED\n##[error]Process completed with exit code 101.\n"
        );
        assert_eq!(readable("no time\nhere\n", 1000), "no time\nhere\n");
        assert_eq!(
            readable("^[[1;31mred^[[0m, not grep '^[[:space:]]'\n", 1000),
            "red, not grep '^[[:space:]]'\n"
        );
    }

    #[test]
    fn each_job_has_its_share_of_a_log_too_long() {
        let line = |job: &str, text: &str| format!("{job}\tUNKNOWN STEP\t{AT} {text}\n");
        let raw = format!(
            "half a line\n{}{}{}{}{}",
            line("test", "noise").repeat(500),
            line("test", "assertion failed: é"),
            line("test", "##[error]exit code 101"),
            line("test", "Post job cleanup."),
            line("gate", "##[error]a job before it failed"),
        );

        let log = readable(&raw, 200);

        assert!(log.starts_with(&format!("== test ==\n{CUT}")), "{log}");
        assert!(
            log.ends_with(
                "noise\nassertion failed: é\n##[error]exit code 101\n\
                 == gate ==\n##[error]a job before it failed\n"
            ),
            "{log}"
        );
        assert!(log.len() <= 200 + CUT.len() + "== test ==\n".len(), "{log}");
    }
}
