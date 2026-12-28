//! `GET /api/image?path=<path>`: an image file of the repository as its bytes, for a Markdown
//! file shown in the code pane (`ui/markdown-links.js`), which draws it in an `<img>`.
//!
//! Only an image is served, and only one of the repository: the path passes the rule of
//! reading a file ([`Repo::inside`]) and, unlike a file shown as text, must still be under
//! the repository's root once every link in it is followed. Its name must end as an image's
//! does and its first bytes must be those of that kind, so no other file is sent to the
//! page under an image's type. The file is opened once, and it is what was opened that is
//! checked and read.
//!
//! An image a pull request changes ([`Site::respond_pull_image`]) passes the same two checks, of
//! its name and of its first bytes, and leaves under the same headers.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use wry::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use wry::http::{Method, Response, StatusCode};

use super::Site;
use super::http::{Reply, filled, not_allowed, query_param, reply, required, status_of};
use crate::error::{Error, Result, error_chain};
use crate::github::pull_file::{PullFile, pull_file};
use crate::repo::Repo;
use crate::standards::OPEN_NOW_NOT_A_LINK;

/// The largest image served, in bytes. Arbitrary: far past a screenshot or a diagram, and
/// short of what would hold a page worker and the webview's memory for long.
pub(crate) const MAX_IMAGE: u64 = 10_000_000;

/// What an image's reply lets it do when it is opened as a document of its own, which the
/// page never does: nothing but its own inline styles. An SVG drawn in an `<img>` runs no
/// script and loads nothing whatever this says; this holds for one reached any other way.
const IMAGE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

/// The kinds of image served.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Avif,
    Svg,
}

impl Kind {
    /// The kind a file named `path` says it is, by its extension in any case.
    fn named(path: &str) -> Option<Self> {
        let (_, extension) = path.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            "avif" => Some(Self::Avif),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    /// The kind `bytes` are, by how a file of each kind starts.
    fn sniffed(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else if bytes.get(4..8) == Some(b"ftyp")
            && matches!(bytes.get(8..12), Some(b"avif" | b"avis"))
        {
            Some(Self::Avif)
        } else if is_svg(bytes) {
            Some(Self::Svg)
        } else {
            None
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
            Self::Svg => "image/svg+xml",
        }
    }
}

/// Whether `bytes` are an SVG document: UTF-8 text whose first element is `<svg`, after at
/// most a byte order mark, an XML declaration, comments and a `<!DOCTYPE>` with no
/// declarations of its own.
fn is_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        let skipped = if rest.starts_with("<?xml") {
            rest.split_once("?>")
        } else if rest.starts_with("<!--") {
            rest.split_once("-->")
        } else if rest.starts_with("<!DOCTYPE") || rest.starts_with("<!doctype") {
            rest.split_once('>')
                .filter(|(doctype, _)| !doctype.contains('['))
        } else {
            break;
        };
        match skipped {
            Some((_, after)) => rest = after.trim_start(),
            None => return false,
        }
    }

    rest.strip_prefix("<svg")
        .and_then(|after| after.chars().next())
        .is_some_and(|next| next.is_whitespace() || next == '>' || next == '/')
}

/// Why an image is not served.
const TOO_LARGE: &str = "larger than the largest image shown";
const NOT_ITS_KIND: &str = "not an image of the kind it is named";

/// The kind of image `path` is named as.
fn kind_named(path: &str) -> Result<Kind> {
    Kind::named(path).ok_or_else(|| Error::BadRequest(format!("not an image by its name: {path}")))
}

/// The reply that gives `image`, or says why there is none.
fn image_reply(image: Result<(Kind, Vec<u8>)>) -> Reply {
    match image {
        Ok((kind, bytes)) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, kind.content_type())
            .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(CACHE_CONTROL, "no-store")
            .header(CONTENT_SECURITY_POLICY, IMAGE_CSP)
            .body(bytes.into())
            .expect("a status code and static headers always make a valid response"),
        Err(error) => reply(
            status_of(&error),
            "text/plain",
            error_chain(&error).into_bytes(),
        ),
    }
}

/// `problem` with `path`, as the error of a file that is there and is no image to show.
fn not_an_image(path: PathBuf, problem: &'static str) -> Error {
    Error::Read {
        path,
        source: io::Error::new(io::ErrorKind::InvalidData, problem),
    }
}

impl Site {
    /// The reply to `/api/image`, as [`Site::respond`] gives it: the image's bytes under its
    /// type, never kept by the webview, so a file drawn again is read again; or why not, as
    /// text. 400 for a path outside the repository or a name that is no image's, 404 for a
    /// missing file, 422 for one too large or whose bytes are not its kind's.
    pub(super) fn respond_image(&self, method: &Method, query: &str) -> Reply {
        if *method != Method::GET {
            return not_allowed("GET ?path=<path>");
        }

        image_reply(required(query, "path").and_then(|path| self.image(&path)))
    }

    /// The reply to `GET /api/hub/pull/image?repo=<path>&number=<n>&path=<path>&at=<commit>`,
    /// with `&before=true` or without: an image file of an open pull request of any repository
    /// the Hub lists, as it is at a commit of it, or as it was in what that commit is compared
    /// with, where the pull request left its base branch. As [`Site::respond_image`] replies: a
    /// 422 is of the picture itself, which asking again does not change.
    pub(super) fn respond_pull_image(&self, method: &Method, query: &str) -> Reply {
        if *method != Method::GET {
            return not_allowed(
                "GET ?repo=<path>&number=<pull request>&path=<path>&at=<commit>[&before=true]",
            );
        }

        match self.pull_image(query) {
            Ok(Err(why)) => reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                "text/plain",
                why.as_bytes().to_vec(),
            ),
            Ok(Ok(image)) => image_reply(Ok(image)),
            Err(error) => image_reply(Err(error)),
        }
    }

    /// The image that `query` asks [`Site::respond_pull_image`] for, its kind and its bytes, or
    /// why what the pull request holds there is not shown.
    fn pull_image(
        &self,
        query: &str,
    ) -> Result<std::result::Result<(Kind, Vec<u8>), &'static str>> {
        let item = self.asked_pull(query)?;
        let path = filled(query, "path", "<path>")?;
        let at = filled(query, "at", "<commit>")?;
        let named = kind_named(&path)?;
        let before = query_param(query, "before")?.as_deref() == Some("true");
        let (gh, search_path) = self.gh()?;

        let file = PullFile {
            url: &item.url,
            path: &path,
            at: &at,
            base: before.then_some(item.base_ref.as_deref().unwrap_or_default()),
        };
        let root = Path::new(&item.repo_path);
        let limit = usize::try_from(MAX_IMAGE).unwrap_or(usize::MAX);
        let bytes = pull_file(&gh, root, &search_path, &file, limit)?;
        let Some(bytes) = bytes else {
            return Ok(Err(TOO_LARGE));
        };
        // What git holds in place of a file kept in Git LFS.
        if bytes.starts_with(b"version https://git-lfs.github.com/") {
            return Ok(Err("kept in Git LFS, which is not read here"));
        }

        if Kind::sniffed(&bytes) != Some(named) {
            return Ok(Err(NOT_ITS_KIND));
        }

        Ok(Ok((named, bytes)))
    }

    /// The image file `path` of the open repository: its kind and its bytes.
    ///
    /// The file is opened once, and everything after is asked of what was opened: that it is
    /// a regular file, its size, its bytes. It is opened without waiting and without
    /// following a link, as another file could take its place after the path was resolved: a
    /// pipe put there does not hold the worker, and a link put there fails the open. What
    /// remains is a folder above it replaced by a link in that moment, which would need
    /// the opened file's own path to see (`F_GETPATH`), and so code this crate does not
    /// allow; whoever can do that can already read the file it would point to.
    fn image(&self, path: &str) -> Result<(Kind, Vec<u8>)> {
        use std::os::unix::fs::OpenOptionsExt;

        let repo = self.repo()?;
        let named = kind_named(path)?;
        let real = inside_root(&repo, path)?;
        let read_error = |source| Error::Read {
            path: real.clone(),
            source,
        };
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_NOW_NOT_A_LINK)
            .open(&real)
            .map_err(read_error)?;
        let meta = opened.metadata().map_err(read_error)?;
        if !meta.is_file() {
            return Err(not_an_image(real, "not a regular file"));
        }

        if too_large(meta.len()) {
            return Err(not_an_image(real, TOO_LARGE));
        }

        // A file that grew past the limit since its size was asked is refused too.
        let Some(bytes) = read_within(opened, MAX_IMAGE).map_err(read_error)? else {
            return Err(not_an_image(
                real,
                "grew past the largest image shown as it was read",
            ));
        };
        if Kind::sniffed(&bytes) != Some(named) {
            return Err(not_an_image(real, NOT_ITS_KIND));
        }

        Ok((named, bytes))
    }
}

/// Whether a file of `bytes` bytes is more than is served.
fn too_large(bytes: u64) -> bool {
    bytes > MAX_IMAGE
}

/// All of `source` when it holds at most `limit` bytes, else `None`: one byte past the limit
/// at most is read to tell.
pub(super) fn read_within(source: impl Read, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    source.take(limit + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// `path` on disk with every link in it followed, once that is known to be under the
/// repository's root, itself with its links followed: a link that leaves the repository is
/// refused as a path written to leave it is.
fn inside_root(repo: &Repo, path: &str) -> Result<PathBuf> {
    let full = repo.inside(path)?;
    let root = fs::canonicalize(repo.root()).map_err(|source| Error::Read {
        path: repo.root().to_path_buf(),
        source,
    })?;

    let real = fs::canonicalize(&full).map_err(|source| Error::Read { path: full, source })?;

    if real.starts_with(&root) {
        Ok(real)
    } else {
        Err(Error::OutsideRepository {
            path: path.to_owned(),
        })
    }
}
