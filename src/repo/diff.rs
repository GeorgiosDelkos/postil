//! Streaming bounded unified diff reader (`git diff` -> [`super::PageDiff`]).

use std::io::{self, Read};
use std::path::Path;
use std::process::Stdio;

use super::git::{Search, git_command};
use super::{DiffLimits, PAGE_DIFF, PageDiff, TooLarge};
use crate::error::{Error, Result};

/// Reads git's error output: its first 64 KiB, which is all a message shows, and the rest let
/// go. Read to the end, not closed early, which would kill git with `SIGPIPE` at its next
/// warning; and beside stdout, on a thread of its own, so neither pipe fills while the other
/// is read (`git diff` can print a warning for every file).
pub(super) fn read_stderr(mut stderr: std::process::ChildStderr) -> String {
    let mut text = Vec::new();
    drop((&mut stderr).take(64 * 1024).read_to_end(&mut text));
    drop(io::copy(&mut stderr, &mut io::sink()));

    String::from_utf8_lossy(&text).into_owned()
}

/// Runs `git diff` in the page's format ([`PAGE_DIFF`]) on `revisions` in `dir`, and reads it
/// within `limits` ([`PageDiff`]). One git process whatever the size: its output is read to
/// the end and what is over the bounds let go as it passes ([`DiffFilter`]), so nothing is
/// held but what the reply carries, and no file is diffed twice. Past `limits.read` it is
/// read no further.
pub(super) fn page_diff(dir: &Path, revisions: &[&str], limits: DiffLimits) -> Result<PageDiff> {
    let args = [PAGE_DIFF.as_slice(), revisions].concat();
    let mut child = git_command(dir, Search::Here)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::SpawnGit)?;
    let stdout = child.stdout.take().expect("stdout is piped above");
    let stderr = child.stderr.take().expect("stderr is piped above");
    let mut filter = DiffFilter::new(limits);
    let (read, stderr) = std::thread::scope(|scope| {
        let message = scope.spawn(move || read_stderr(stderr));
        // The pipe is closed once read (`read` owns it): after a failed read git ends at its
        // next write (`SIGPIPE`), and the stderr thread, which waits for it to end, with it.
        let read = filter.read(io::BufReader::with_capacity(DIFF_CHUNK, stdout));
        if filter.cut_short || read.is_err() {
            drop(child.kill());
        }

        (read, message.join().unwrap_or_default())
    });

    let status = child.wait().map_err(Error::SpawnGit)?;
    let command = args.join(" ");

    // Stopped at the bound, git ended at a write to the closed pipe: that is no failure.
    if filter.cut_short {
        return Ok(filter.finish());
    }

    if let Err(source) = read {
        return Err(Error::Git {
            command,
            stderr: format!("its output could not be read: {source}"),
        });
    }

    if !status.success() {
        return Err(Error::Git { command, stderr });
    }

    Ok(filter.finish())
}

/// The most of one line of a diff read at a time, in bytes: a longer line (a minified file's)
/// passes in pieces, so a line of any length is not held to be let go.
#[cfg(test)]
pub(super) const DIFF_CHUNK: usize = 64 * 1024;
#[cfg(not(test))]
const DIFF_CHUNK: usize = 64 * 1024;

/// Reads `git diff`'s output into a [`PageDiff`] within its [`DiffLimits`].
///
/// While the whole diff fits `total`, everything is kept. From the moment it does not, a
/// file keeps its hunks only when its own diff is within `file` and the patch stays within
/// `total` with it; the files already read are held to the same bound then
/// ([`DiffFilter::drop_large`]). A file that loses its hunks keeps its header lines, which
/// are small and say what the page needs of it (its path, new or deleted, binary), and its
/// lines are counted as they pass. The headers are kept whatever they add up to, as a
/// listing of the files is not bounded either.
pub(super) struct DiffFilter {
    limits: DiffLimits,
    /// The patch kept so far.
    patch: Vec<u8>,
    /// The `diff --git` headers read so far.
    files: usize,
    /// The file being read, once the first header came.
    current: Option<DiffFile>,
    /// The files read whole, each where its text ends in `patch`, one after the other:
    /// filled only until the diff goes over `total`, which is when they are looked at again.
    whole: Vec<DiffFile>,
    /// Whether the diff went over `total`.
    over: bool,
    too_large: Vec<TooLarge>,
    /// The bytes of output read so far.
    seen: u64,
    /// Whether the reading stopped at `read`, before the output ended.
    cut_short: bool,
}

/// A file of the diff a [`DiffFilter`] reads.
#[derive(Debug, Clone, Copy)]
struct DiffFile {
    /// Its place among the files, from 0.
    index: usize,
    /// Where its text starts in the patch.
    start: usize,
    /// Where its first hunk starts in the patch: `None` before one came. A binary file, or
    /// one whose mode alone changed, has none.
    hunks: Option<usize>,
    /// Where its text ends in the patch, once read whole.
    end: usize,
    /// Whether its hunks were dropped, and the rest of them is passed over.
    cut: bool,
    added: u64,
    removed: u64,
}

impl DiffFile {
    /// This file as one too large to show.
    fn too_large(&self) -> TooLarge {
        TooLarge {
            file: self.index,
            added: self.added,
            removed: self.removed,
        }
    }
}

impl DiffFilter {
    pub(super) fn new(limits: DiffLimits) -> Self {
        Self {
            limits,
            patch: Vec::new(),
            files: 0,
            current: None,
            whole: Vec::new(),
            over: false,
            too_large: Vec::new(),
            seen: 0,
            cut_short: false,
        }
    }

    /// Reads `output` to its end, or as far as `read` allows, a line or [`DIFF_CHUNK`] bytes
    /// of one at a time.
    pub(super) fn read(&mut self, mut output: impl io::BufRead) -> io::Result<()> {
        let mut piece = Vec::new();
        // Whether the piece starts a line: not when it is the rest of a long one.
        let mut starts_line = true;
        loop {
            piece.clear();
            let mut limited = (&mut output).take(DIFF_CHUNK as u64);
            if io::BufRead::read_until(&mut limited, b'\n', &mut piece)? == 0 {
                return Ok(());
            }
            self.take(&piece, starts_line);
            starts_line = piece.ends_with(b"\n");
            self.seen += piece.len() as u64;
            if self.seen > self.limits.read {
                self.stop();
                return Ok(());
            }
        }
    }

    /// Stops the reading before the output ended: the file being read was not read whole, so
    /// its hunks go, and it is listed with the lines counted so far.
    fn stop(&mut self) {
        self.cut_short = true;
        if let Some(file) = &mut self.current {
            if let Some(hunks) = file.hunks {
                if !file.cut {
                    self.patch.truncate(hunks);
                    file.cut = true;
                }
            } else {
                // Read limit hit mid-header before any `@@`: drop the incomplete header cleanly.
                self.patch.truncate(file.start);
                self.current = None;
            }
        }
    }

    /// Takes the next piece of the diff: a line, or part of one longer than [`DIFF_CHUNK`].
    fn take(&mut self, piece: &[u8], starts_line: bool) {
        // No line of a hunk starts so: each starts with a space, `+`, `-` or `\`.
        if starts_line && piece.starts_with(b"diff --git ") {
            self.end_file();
            self.current = Some(DiffFile {
                index: self.files,
                start: self.patch.len(),
                hunks: None,
                end: 0,
                cut: false,
                added: 0,
                removed: 0,
            });
            self.files += 1;
        }
        let Some(mut file) = self.current else {
            self.patch.extend_from_slice(piece);

            return;
        };
        if starts_line {
            match (file.hunks, piece.first()) {
                (None, _) if piece.starts_with(b"@@") => file.hunks = Some(self.patch.len()),
                // Past the first hunk header only: `--- a/x` and `+++ b/x` come before it.
                (Some(_), Some(b'+')) => file.added += 1,
                (Some(_), Some(b'-')) => file.removed += 1,
                _ => {}
            }
        }
        if !file.cut {
            self.patch.extend_from_slice(piece);
            self.bound(&mut file);
        }
        self.current = Some(file);
    }

    /// Holds the patch to the limits after a piece of `file`, the one being read, was added:
    /// drops its hunks when the diff is over `total` and the file is what does not fit.
    fn bound(&mut self, file: &mut DiffFile) {
        // The header lines are kept whatever the size.
        let Some(mut hunks) = file.hunks else { return };
        if !self.over && self.patch.len() as u64 > self.limits.total {
            self.over = true;
            let dropped = self.drop_large();
            file.start -= dropped;
            hunks -= dropped;
            file.hunks = Some(hunks);
        }
        if self.over
            && (self.patch.len() as u64 > self.limits.total
                || (self.patch.len() - file.start) as u64 > self.limits.file)
        {
            self.patch.truncate(hunks);
            file.cut = true;
        }
    }

    /// The file being read ended: it is too large when its hunks were dropped, and else
    /// remembered while the whole diff may still fit.
    fn end_file(&mut self) {
        let Some(mut file) = self.current.take() else {
            return;
        };
        if file.cut {
            self.too_large.push(file.too_large());
        } else if !self.over {
            file.end = self.patch.len();
            self.whole.push(file);
        }
    }

    /// Drops the hunks of the files read whole whose diff is over the bound of one file,
    /// closing the patch up over them, and returns the bytes dropped. Called once, when the
    /// diff first goes over `total`: until then no file was held to that bound.
    fn drop_large(&mut self) -> usize {
        // Up to `read` the patch was looked at, and what is kept of it is before `write`.
        let (mut read, mut write) = (0, 0);
        for file in std::mem::take(&mut self.whole) {
            let large = (file.end - file.start) as u64 > self.limits.file;
            let keep = match file.hunks {
                Some(hunks) if large => {
                    self.too_large.push(file.too_large());
                    hunks
                }
                _ => file.end,
            };
            self.patch.copy_within(read..keep, write);
            write += keep - read;
            read = file.end;
        }

        let len = self.patch.len();
        self.patch.copy_within(read..len, write);
        self.patch.truncate(write + len - read);

        read - write
    }

    /// The diff read, once the output ended.
    pub(super) fn finish(mut self) -> PageDiff {
        self.end_file();
        PageDiff {
            patch: match String::from_utf8(self.patch) {
                Ok(patch) => patch,
                Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
            },
            too_large: self.too_large,
            cut_short: self.cut_short,
            new_files_left_out: false,
        }
    }
}
