//! One file of a pull request as GitHub has it, before the pull request or at a commit of it: its
//! bytes, for a change the page cannot show as lines (an image).

use std::ffi::OsStr;
use std::path::Path;

use super::compare::{in_path, is_commit};
use super::{gh_failed, run};
use crate::error::{Error, Result};
use crate::hub::blocked::RepoId;

/// The file to read.
pub(crate) struct PullFile<'a> {
    /// The pull request's page, which names the repository.
    pub(crate) url: &'a str,
    /// Its path in the repository.
    pub(crate) path: &'a str,
    /// A commit of the pull request.
    pub(crate) at: &'a str,
    /// The branch the pull request merges into, for the file as it was where `at` left it.
    pub(crate) base: Option<&'a str>,
}

/// The bytes of `file`, or `None` when it has more than `limit`.
///
/// # Errors
///
/// [`Error::BadRequest`] when `file` names no repository, path, commit or branch, and
/// [`Error::GitHub`] when `gh` fails, as for a file that is not there.
pub(crate) fn pull_file(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    file: &PullFile<'_>,
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    // A part of dots would lead the endpoint to another one.
    let is_path = file
        .path
        .split('/')
        .all(|part| !matches!(part, "" | "." | ".."));
    let repo = RepoId::of_url(file.url)
        .filter(|_| is_path && is_commit(file.at) && file.base != Some(""))
        .ok_or_else(|| {
            Error::BadRequest("a file is read by its path, at a full commit id".to_owned())
        })?;
    let (host, owner, name) = repo.parts();

    let left_base = match file.base {
        Some(base) => {
            let endpoint = format!(
                "repos/{owner}/{name}/compare/{}...{}?per_page=1",
                in_path(base),
                file.at
            );
            let asked = ".merge_base_commit.sha";
            let args = ["api", &endpoint, "--hostname", host, "--jq", asked];
            let told = run(program, dir, search_path, &args, None)?;
            let commit = told.trim().to_owned();
            if !is_commit(&commit) {
                return Err(gh_failed(
                    &args,
                    "where the pull request left its base could not be read".to_owned(),
                ));
            }

            Some(commit)
        }
        None => None,
    };

    // Asked for as base64: `gh` puts what it prints through a filter for text, which stops at the
    // bytes of a picture (seen 2026-12-28, "transform: short source buffer").
    let endpoint = format!(
        "repos/{owner}/{name}/contents/{}?ref={}",
        in_path(file.path),
        left_base.as_deref().unwrap_or(file.at)
    );
    let asked = ".size, .encoding, .sha, .content";
    let args = ["api", &endpoint, "--hostname", host, "--jq", asked];
    let told = run(program, dir, search_path, &args, None)?;
    let unread = || gh_failed(&args, "the file could not be read".to_owned());
    let mut parts = told.splitn(4, '\n');
    let mut part = || parts.next().unwrap_or_default();
    let (size, encoding, blob, content) = (part(), part(), part(), part());
    if size.parse::<usize>().map_err(|_| unread())? > limit {
        return Ok(None);
    }
    if encoding == "base64" {
        return decoded(content).map(Some).ok_or_else(unread);
    }
    if !is_commit(blob) {
        return Err(unread());
    }

    // Past 1 MB GitHub leaves the content out there, and gives it here.
    let endpoint = format!("repos/{owner}/{name}/git/blobs/{blob}");
    let args = ["api", &endpoint, "--hostname", host, "--jq", ".content"];
    let content = run(program, dir, search_path, &args, None)?;

    decoded(&content).map(Some).ok_or_else(unread)
}

/// The bytes that `text` writes in base64, on one line or several; `None` when it is not that.
fn decoded(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0_u32, 0);
    let digits = text.trim_end().trim_end_matches('=').bytes();
    for digit in digits.filter(|byte| !byte.is_ascii_whitespace()) {
        let value = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(held >> bits).ok()?);
            held &= (1 << bits) - 1;
        }
    }

    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::decoded;

    #[test]
    fn base64_is_read_as_github_writes_it() {
        let read = |text| decoded(text).map(|bytes| String::from_utf8(bytes).unwrap());
        for (text, bytes) in [
            ("", ""),
            ("YQ==\n", "a"),
            ("YWI=\n", "ab"),
            ("YWJj\nZGVm\nPz8/\nfn5+\n", "abcdef???~~~"),
        ] {
            assert_eq!(read(text).as_deref(), Some(bytes), "{text}");
        }
        assert_eq!(decoded("iVBO/w=="), Some(vec![0x89, b'P', b'N', 0xff]));
        assert_eq!(decoded("{\"message\""), None);
    }
}
