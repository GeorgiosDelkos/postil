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
    /// The commits came on top of it: their unified diff.
    Added(String),
    /// Another branch may have been merged in among them. Their diff would hold its changes, and
    /// not those a wrong merge undid: this is the diff the pull request itself had at the commit.
    Merged(String),
}

/// How many commits GitHub's comparison lists at most, those past it unseen.
const MAX_LISTED: usize = 250;

/// What changed from commit `from` to commit `to` of a pull request into branch `base` of the
/// repository `gh` works on in `dir`.
///
/// # Errors
///
/// [`Error::BadRequest`] when either is no full commit id; [`Error::GitHub`] when `gh` fails or
/// its answer cannot be read.
pub(crate) fn changed_since(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (base, from, to): (&str, &str, &str),
) -> Result<Since> {
    if !is_commit(from) || !is_commit(to) {
        return Err(Error::BadRequest(
            "from and head must be full commit ids".to_owned(),
        ));
    }

    let repo = resolve_repo(program, dir, search_path)?;
    let between = |start: &str, end: &str| format!("repos/{}/compare/{start}...{end}", repo.slug);
    let endpoint = between(from, to);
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
        "identical" => return Ok(Since::Added(String::new())),
        _ => return Ok(Since::Replaced),
    }

    let has_merge = merges > 0 || commits > MAX_LISTED;
    let endpoint = if has_merge {
        between(&in_path(base), from)
    } else {
        endpoint
    };
    let accept = "Accept: application/vnd.github.diff";
    let args = ["api", &endpoint, host[0], host[1], "-H", accept];
    let diff = run(program, dir, search_path, &args, None)?;

    Ok(if has_merge {
        Since::Merged(diff)
    } else {
        Since::Added(diff)
    })
}

/// Branch name `name` as a part of an endpoint: a `#`, a `%` or a `{` in it would say something
/// else there.
pub(super) fn in_path(name: &str) -> String {
    let mut path = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.".contains(&byte) {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }

    path
}

/// Whether `id` is a commit's whole id, of either length git has.
pub(super) fn is_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}
