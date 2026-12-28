//! What changed between two commits of a pull request: the one its reviewer read, and the one it
//! is at now.

use std::ffi::OsStr;
use std::path::Path;

use super::{resolve_repo, run};
use crate::error::{Error, Result};

/// What came to a pull request after a commit of it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Since {
    /// The commit is no part of it any more, after a rebase or a force push: what changed since
    /// cannot be told from what was there before.
    Replaced,
    /// The commits came on top of it: their unified diff, and whether another branch may have
    /// been merged in with them, whose changes the diff then holds too.
    Added { diff: String, has_merge: bool },
}

/// How many commits GitHub's comparison lists at most, those past it unseen.
const MAX_LISTED: usize = 250;

/// What changed from commit `from` to commit `to` of the repository `gh` works on in `dir`.
///
/// # Errors
///
/// [`Error::BadRequest`] when either is no full commit id; [`Error::GitHub`] when `gh` fails or
/// its answer cannot be read.
pub(crate) fn changed_since(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (from, to): (&str, &str),
) -> Result<Since> {
    if !is_commit(from) || !is_commit(to) {
        return Err(Error::BadRequest(
            "from and head must be full commit ids".to_owned(),
        ));
    }

    let repo = resolve_repo(program, dir, search_path)?;
    let endpoint = format!("repos/{}/compare/{from}...{to}", repo.slug);
    let host = ["--hostname", &repo.host];
    let asked = "[.status, .total_commits, ([.commits[] | select((.parents | length) > 1)] | \
                 length)] | @tsv";
    let args = ["api", &endpoint, host[0], host[1], "--jq", asked];
    let told = match run(program, dir, search_path, &args, None) {
        Ok(told) => told,
        // GitHub drops a commit no branch holds, some time after the force push.
        Err(Error::GitHub { message, .. }) if message.contains("HTTP 404") => {
            return Ok(Since::Replaced);
        }
        Err(error) => return Err(error),
    };
    let mut fields = told.trim().split('\t');
    let status = fields.next().unwrap_or_default();
    let mut count = || fields.next()?.parse::<usize>().ok();
    let (Some(commits), Some(merges)) = (count(), count()) else {
        return Err(Error::GitHub {
            command: "gh api".to_owned(),
            message: "how the two commits compare could not be read".to_owned(),
        });
    };
    match status {
        "ahead" => {}
        "identical" => {
            return Ok(Since::Added {
                diff: String::new(),
                has_merge: false,
            });
        }
        _ => return Ok(Since::Replaced),
    }

    let accept = "Accept: application/vnd.github.diff";
    let args = ["api", &endpoint, host[0], host[1], "-H", accept];
    let diff = run(program, dir, search_path, &args, None)?;

    Ok(Since::Added {
        diff,
        has_merge: merges > 0 || commits > MAX_LISTED,
    })
}

/// Whether `id` is a commit's whole id, of either length git has.
fn is_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}
