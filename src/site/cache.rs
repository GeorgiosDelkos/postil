//! Bounded in-memory caches used by [`super::Site`] to avoid redundant disk reads,
//! tree-sitter highlighting, and JSON parsing across requests.

use std::sync::Arc;
use std::time::SystemTime;

use crate::notes;
use crate::repo::{FileStamp, Repo};
use crate::settings;
use crate::usage::ledger;

/// Cached parsed `usage.jsonl` records, invalidated when `(modified, len)` changes.
pub(super) struct LedgerCache {
    pub(super) modified: Option<SystemTime>,
    /// The file's length when it was last read: unchanged with the same `modified`, nothing
    /// was written since, even when a torn last line keeps `parsed_offset` short of it.
    pub(super) seen_len: u64,
    pub(super) parsed_offset: u64,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) records: Arc<[ledger::LedgerRecord]>,
}

/// Cached `settings.json` load result, invalidated when [`FileStamp`] changes.
pub(super) struct SettingsCache {
    /// `None` when the file did not exist at the cached check.
    pub(super) stamp: Option<FileStamp>,
    pub(super) loaded: settings::Loaded,
}

/// A bounded cache of serialized JSON replies, the least recently used let go first.
#[derive(Debug)]
pub(super) struct ReplyCache<K> {
    /// The least recently used first.
    pub(super) entries: Vec<CachedReply<K>>,
    pub(super) total_bytes: usize,
}

#[derive(Debug)]
pub(super) struct CachedReply<K> {
    key: K,
    json: Arc<[u8]>,
    /// The bytes it counts for in the cache's total.
    bytes: usize,
}

/// The most a [`ReplyCache`] holds.
struct Bounds {
    entries: usize,
    bytes: usize,
}

impl<K> Default for ReplyCache<K> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            total_bytes: 0,
        }
    }
}

impl<K> ReplyCache<K> {
    /// The reply whose key `is` finds, which becomes the most recently used.
    fn find(&mut self, is: impl Fn(&K) -> bool) -> Option<Arc<[u8]>> {
        let index = self.entries.iter().position(|entry| is(&entry.key))?;
        let entry = self.entries.remove(index);
        let json = Arc::clone(&entry.json);
        self.entries.push(entry);

        Some(json)
    }

    /// Keeps `reply` within `bounds`, in place of the one whose key `same` finds.
    fn keep(&mut self, reply: CachedReply<K>, bounds: &Bounds, same: impl Fn(&K, &K) -> bool) {
        let replaced = self
            .entries
            .iter()
            .position(|entry| same(&entry.key, &reply.key));
        if let Some(index) = replaced {
            self.let_go(index);
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= bounds.entries
                || self.total_bytes.saturating_add(reply.bytes) > bounds.bytes)
        {
            self.let_go(0);
        }

        self.total_bytes = self.total_bytes.saturating_add(reply.bytes);
        self.entries.push(reply);
    }

    fn let_go(&mut self, index: usize) {
        let gone = self.entries.remove(index);
        self.total_bytes = self.total_bytes.saturating_sub(gone.bytes);
    }
}

const HIGHLIGHT_CACHE_BOUNDS: Bounds = Bounds {
    entries: 128,
    bytes: 4 * 1024 * 1024,
};
const HIGHLIGHT_CACHE_MAX_ENTRY_BYTES: usize = 512 * 1024;

/// The `POST /api/highlight` replies for Markdown code blocks, by language and text.
pub(super) type HighlightCache = ReplyCache<HighlightKey>;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct HighlightKey {
    language: String,
    text: String,
}

impl HighlightCache {
    pub(super) fn get(&mut self, language: &str, text: &str) -> Option<Arc<[u8]>> {
        self.find(|key| key.language == language && key.text == text)
    }

    pub(super) fn insert(&mut self, language: String, text: String, json: Arc<[u8]>) {
        let bytes = language
            .len()
            .saturating_add(text.len())
            .saturating_add(json.len());
        if bytes > HIGHLIGHT_CACHE_MAX_ENTRY_BYTES {
            return;
        }

        let key = HighlightKey { language, text };
        self.keep(
            CachedReply { key, json, bytes },
            &HIGHLIGHT_CACHE_BOUNDS,
            HighlightKey::eq,
        );
    }
}

pub(super) const FILE_CACHE_CAP: usize = 24;
const FILE_CACHE_BOUNDS: Bounds = Bounds {
    entries: FILE_CACHE_CAP,
    bytes: 32 * 1024 * 1024,
};
/// Largest single serialized `GET /api/file` response eligible for caching.
pub(super) const FILE_CACHE_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

/// The `GET /api/file` replies for the open project, one for each path, by its file's stamp.
pub(super) type FileCache = ReplyCache<FileKey>;

#[derive(Debug)]
pub(super) struct FileKey {
    path: String,
    stamp: FileStamp,
}

impl FileCache {
    pub(super) fn get(&mut self, path: &str, stamp: FileStamp) -> Option<Arc<[u8]>> {
        self.find(|key| key.path == path && key.stamp == stamp)
    }

    pub(super) fn insert(&mut self, path: String, stamp: FileStamp, json: Arc<[u8]>) {
        let bytes = json.len();
        if bytes > FILE_CACHE_MAX_ENTRY_BYTES {
            return;
        }

        let key = FileKey { path, stamp };
        self.keep(
            CachedReply { key, json, bytes },
            &FILE_CACHE_BOUNDS,
            |a, b| a.path == b.path,
        );
    }
}

/// Cached `GET /api/notes` serialized JSON keyed by `review.json` stamp and referenced file stamps.
#[derive(Debug)]
pub(super) struct NotesCache {
    pub(super) review_stamp: Option<FileStamp>,
    pub(super) path_stamps: Vec<(String, PathStamp)>,
    pub(super) json: Arc<[u8]>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PathStamp {
    File(Option<FileStamp>),
    Kind(Option<crate::repo::PathKind>),
}

impl NotesCache {
    pub(super) fn matches(&self, repo: &Repo) -> bool {
        if FileStamp::at(&repo.review_file()) != self.review_stamp {
            return false;
        }
        self.path_stamps
            .iter()
            .all(|(path, expected)| match expected {
                PathStamp::File(expected_stamp) => {
                    let current = repo.inside(path).ok().and_then(|full| FileStamp::at(&full));
                    current == *expected_stamp
                }
                PathStamp::Kind(expected_kind) => repo.kind(path).ok().flatten() == *expected_kind,
            })
    }

    /// The stamps of the files and paths `review`'s notes are on. Taken before the notes are
    /// placed ([`notes::current_with`]), so a file changed while they are placed fails the
    /// next [`NotesCache::matches`] rather than pinning the reply placed from the older text.
    pub(super) fn path_stamps(repo: &Repo, review: &notes::Review) -> Vec<(String, PathStamp)> {
        let mut seen_files = std::collections::HashSet::new();
        let mut seen_paths = std::collections::HashSet::new();
        let mut path_stamps = Vec::new();
        for (path, is_line) in review.referenced_targets() {
            if is_line {
                if seen_files.insert(path.to_owned()) {
                    let stamp = repo.inside(path).ok().and_then(|full| FileStamp::at(&full));
                    path_stamps.push((path.to_owned(), PathStamp::File(stamp)));
                }
            } else if seen_paths.insert(path.to_owned()) {
                let kind = repo.kind(path).ok().flatten();
                path_stamps.push((path.to_owned(), PathStamp::Kind(kind)));
            }
        }

        path_stamps
    }
}
