//! The log of a failed CI job, as a reader or an agent needs it: what led to the failure, without
//! what GitHub Actions adds around it.

use crate::hub::eval::strip_ansi_escapes;

/// What stands for a part of a log that was left out.
pub(super) const CUT: &str = "... (log truncated) ...\n";

/// What GitHub Actions starts the line with that says a step failed.
const ERROR: &str = "##[error]";
/// What the runner says as it starts to clean up after a job, and at the end of that.
const CLEANUP: &str = "Post job cleanup.";
const ORPHANS: &str = "Cleaning up orphan processes";
/// What it says after that of each process it ended.
const ORPHAN: &str = "Terminate orphan process";

/// The least of a job's log worth showing, in bytes: of jobs too many for that, the first ones.
const LEAST: usize = 500;
/// The room for the line that counts the jobs left out.
const MORE_ROOM: usize = 40;

/// Whose log it is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Of {
    /// The failed jobs of a run, as `gh run view --log-failed` prints them: each line is
    /// `<job>\t<step>\t<time> <text>`.
    Run,
    /// One job, as the API sends it: `<time> <text>`.
    Job,
}

/// One job, by its name; empty for one read alone.
struct Job<'a> {
    name: &'a str,
    lines: Vec<String>,
    /// Whether its last line was said: another of the same name follows.
    is_over: bool,
}

/// What a job's log holds: `cause`, all up to the last error, and `after`, what later steps said
/// of it (one that runs `if: failure()`) before the runner cleaned up.
struct Told {
    heading: String,
    cause: String,
    after: String,
}

/// The log `raw`, without what the runner does after a job, the time of each line, colors, and
/// the job's name on each line, which heads its part when there are several. Within `most` bytes:
/// of a log too long the end of what led to each job's error is kept, and each job has its share,
/// as the last one often only says that another failed.
pub(super) fn readable(raw: &str, of: Of, most: usize) -> String {
    let jobs = jobs_in(raw, of);
    let is_alone = jobs.len() == 1;
    let told: Vec<Told> = jobs.iter().map(|job| told_by(job, is_alone)).collect();

    let around = |each: &Told| each.heading.len() + 2 * CUT.len();
    let mut room = most.saturating_sub(MORE_ROOM);
    let mut shown = 0;
    for each in &told {
        let least = around(each) + each.size().min(LEAST);
        if shown > 0 && least > room {
            break;
        }

        room = room.saturating_sub(least);
        shown += 1;
    }

    let (shown, more) = told.split_at(shown);
    let kept: usize = shown.iter().map(around).sum::<usize>() + MORE_ROOM;
    let shares = shares_of(shown, most.saturating_sub(kept));
    let mut log: String = shown
        .iter()
        .zip(shares)
        .map(|(each, share)| each.within(share))
        .collect();
    if !more.is_empty() {
        log.push_str(&format!("== {} more failed ==\n", more.len()));
    }

    log
}

/// The jobs of the log `raw`, each with its lines as they read.
fn jobs_in(raw: &str, of: Of) -> Vec<Job<'_>> {
    let mut jobs: Vec<Job<'_>> = Vec::new();
    for line in raw.lines() {
        let named = match line.splitn(3, '\t').collect::<Vec<_>>()[..] {
            [name, _step, text] if of == Of::Run => Some((name, text)),
            _ => None,
        };
        let text = named.map_or(line, |(_, text)| text);
        let text = after_stamp(text).unwrap_or(text);

        let is_new = jobs.last().is_none_or(|job| {
            named.is_some_and(|(name, _)| {
                job.name != name || (job.is_over && !text.starts_with(ORPHAN))
            })
        });
        if is_new {
            jobs.push(Job {
                name: named.map_or("", |(name, _)| name),
                lines: Vec::new(),
                is_over: false,
            });
        }

        let job = jobs.last_mut().expect("one was just pushed");
        job.is_over |= text == ORPHANS;
        if text != "##[endgroup]" {
            let text = text.strip_prefix("##[group]").unwrap_or(text);
            job.lines.push(without_colors(text));
        }
    }

    jobs
}

fn told_by(job: &Job<'_>, is_alone: bool) -> Told {
    let error = job.lines.iter().rposition(|line| line.starts_with(ERROR));
    let (cause, rest) = job.lines.split_at(error.map_or(0, |at| at + 1));
    let end = rest
        .iter()
        .position(|line| line == CLEANUP || line == ORPHANS)
        .unwrap_or(rest.len());
    let (cause, after) = if error.is_some() {
        (cause, &rest[..end])
    } else {
        (&rest[..end], cause)
    };
    let heading = if is_alone {
        String::new()
    } else {
        format!("== {} ==\n", job.name)
    };

    Told {
        heading,
        cause: text_of(cause),
        after: text_of(after),
    }
}

impl Told {
    fn size(&self) -> usize {
        self.cause.len() + self.after.len()
    }

    /// Its text within `share` bytes, besides its heading and what stands for what was left out:
    /// a third at most of what came after the error, unless the rest leaves more.
    fn within(&self, share: usize) -> String {
        let after = self.after.len().min(share / 3);
        let cause = self.cause.len().min(share - after);
        let after = self.after.len().min(share - cause);

        format!(
            "{}{}{}",
            self.heading,
            end_of(&self.cause, cause),
            end_of(&self.after, after)
        )
    }
}

/// The last `most` bytes of `text`, or a few less, saying so when that is not all.
fn end_of(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_owned();
    }

    format!(
        "{CUT}{}",
        &text[text.ceil_char_boundary(text.len() - most)..]
    )
}

/// How many bytes each of `told` gets of `room`: what a short one does not use is shared among
/// the longer ones.
fn shares_of(told: &[Told], room: usize) -> Vec<usize> {
    let mut by_size: Vec<usize> = (0..told.len()).collect();
    by_size.sort_by_key(|&at| told[at].size());
    let mut shares = vec![0; told.len()];
    let mut left = room;
    for (done, &at) in by_size.iter().enumerate() {
        shares[at] = told[at].size().min(left / (told.len() - done));
        left -= shares[at];
    }

    shares
}

/// `lines` as one text, with one blank line at most between two others.
fn text_of(lines: &[String]) -> String {
    let mut text = String::new();
    let mut is_after_blank = true;
    for line in lines {
        let is_blank = line.trim().is_empty();
        if !(is_blank && is_after_blank) {
            text.push_str(line.trim_end());
            text.push('\n');
        }

        is_after_blank = is_blank;
    }

    text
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

    /// The line `text` of job `job`, as `gh run view --log-failed` prints it.
    fn line(job: &str, text: &str) -> String {
        format!("{job}\tUNKNOWN STEP\t{AT} {text}\n")
    }

    #[test]
    fn a_job_s_log_ends_where_the_runner_cleans_up() {
        let raw = format!(
            "\u{feff}{AT} ##[group]Run cargo test\n{AT} ##[endgroup]\n{AT} \n{AT} \n\
             {AT} \x1b[31mtest a ... FAILED\x1b[0m\n{AT} ##[error]Process completed with exit \
             code 101.\n{AT} the screenshot differs\n{AT} Post job cleanup.\n\
             {AT} Cleaning up orphan processes\n"
        );

        // What a later step says of the failure is kept.
        assert_eq!(
            readable(&raw, Of::Job, 1000),
            "Run cargo test\n\ntest a ... FAILED\n\
             ##[error]Process completed with exit code 101.\nthe screenshot differs\n"
        );
        let plain = "no time\nPost job cleanup.\n";
        assert_eq!(readable(plain, Of::Job, 1000), "no time\n");
        assert_eq!(
            readable("^[[1;31mred^[[0m, not grep '^[[:space:]]'\n", Of::Job, 1000),
            "red, not grep '^[[:space:]]'\n"
        );

        // What a job prints with tabs is not taken for another job's.
        let tabs = format!("{AT} the cause\napp\tstep\t{AT} hi\n");
        assert!(readable(&tabs, Of::Job, 1000).starts_with("the cause\n"));
    }

    #[test]
    fn much_said_after_the_error_leaves_what_led_to_it() {
        let raw = format!(
            "{}the cause\n##[error]exit code 1\n{}the end\n",
            "before\n".repeat(200),
            "after\n".repeat(500)
        );

        let log = readable(&raw, Of::Job, 700);

        assert!(
            log.contains("before\nthe cause\n##[error]exit code 1\n"),
            "{log}"
        );
        assert!(log.ends_with("after\nthe end\n"), "{log}");
        assert_eq!(log.matches(CUT).count(), 2, "{log}");
        assert!(log.len() <= 700, "{}", log.len());
    }

    #[test]
    fn each_job_has_its_share_of_a_log_too_long() {
        let raw = format!(
            "{}{}{}test\tstep\ta line without a time\n{}{}",
            line("test", "noise").repeat(500),
            line("test", "assertion failed: é"),
            line("test", "##[error]exit code 101"),
            line("test", CLEANUP),
            line("gate", "##[error]a job before it failed"),
        );

        let log = readable(&raw, Of::Run, 800);

        assert!(log.starts_with(&format!("== test ==\n{CUT}")), "{log}");
        assert!(
            log.ends_with(
                "noise\nassertion failed: é\n##[error]exit code 101\na line without a time\n\
                 == gate ==\n##[error]a job before it failed\n"
            ),
            "{log}"
        );
        assert!(log.len() <= 800, "{log}");
    }

    #[test]
    fn many_failed_jobs_are_counted_past_those_there_is_room_for() {
        let failed = |name: &str| {
            line(name, "noise").repeat(100)
                + &line(name, "the cause")
                + &line(name, "##[error]exit code 1")
                + &line(name, CLEANUP)
                + &line(name, ORPHANS)
                + &line(name, "Terminate orphan process: pid (1)")
        };

        // Two of a matrix may have the same name.
        let log = readable(&failed("build").repeat(60), Of::Run, 2400);

        let shown = log.matches("the cause\n##[error]exit code 1\n").count();
        assert!(shown >= 3, "{log}");
        assert_eq!(log.matches("== build ==\n").count(), shown, "{log}");
        assert!(
            log.ends_with(&format!("== {} more failed ==\n", 60 - shown)),
            "{log}"
        );
        assert!(log.len() <= 2400, "{}", log.len());
        assert!(!log.contains("orphan"), "{log}");
    }
}
