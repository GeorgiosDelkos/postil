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

/// Bounded LRU cache of serialized `POST /api/highlight` JSON responses for Markdown code blocks.
const HIGHLIGHT_CACHE_CAP: usize = 128;
const HIGHLIGHT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
const HIGHLIGHT_CACHE_MAX_ENTRY_BYTES: usize = 512 * 1024;

#[derive(Debug, Default)]
pub(super) struct HighlightCache {
    entries: Vec<CachedHighlight>,
    total_bytes: usize,
}

#[derive(Debug)]
struct CachedHighlight {
    language: String,
    text: String,
    pub(super) json: Arc<[u8]>,
}

impl HighlightCache {
    pub(super) fn get(&mut self, language: &str, text: &str) -> Option<Arc<[u8]>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.language == language && entry.text == text)?;
        let entry = self.entries.remove(index);
        let json = Arc::clone(&entry.json);
        self.entries.push(entry);

        Some(json)
    }

    pub(super) fn insert(&mut self, language: String, text: String, json: Arc<[u8]>) {
        let weight = language
            .len()
            .saturating_add(text.len())
            .saturating_add(json.len());
        if weight > HIGHLIGHT_CACHE_MAX_ENTRY_BYTES {
            return;
        }

        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.language == language && entry.text == text)
        {
            let old = self.entries.remove(index);
            let old_w = old.language.len() + old.text.len() + old.json.len();
            self.total_bytes = self.total_bytes.saturating_sub(old_w);
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= HIGHLIGHT_CACHE_CAP
                || self.total_bytes.saturating_add(weight) > HIGHLIGHT_CACHE_MAX_BYTES)
        {
            let evicted = self.entries.remove(0);
            let old_w = evicted.language.len() + evicted.text.len() + evicted.json.len();
            self.total_bytes = self.total_bytes.saturating_sub(old_w);
        }

        self.total_bytes = self.total_bytes.saturating_add(weight);
        self.entries.push(CachedHighlight {
            language,
            text,
            json,
        });
    }
}

/// Bounded LRU cache of serialized `GET /api/file` JSON responses for the open project.
#[cfg(test)]
pub(super) const FILE_CACHE_CAP: usize = 24;
#[cfg(not(test))]
const FILE_CACHE_CAP: usize = 24;
/// Maximum total bytes held by [`FileCache`] across all cached entries.
const FILE_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Largest single serialized `GET /api/file` response eligible for caching.
pub(super) const FILE_CACHE_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
pub(super) struct FileCache {
    pub(super) entries: Vec<CachedFile>,
    pub(super) total_bytes: usize,
}

#[derive(Debug)]
pub(super) struct CachedFile {
    path: String,
    stamp: FileStamp,
    json: Arc<[u8]>,
}

impl FileCache {
    pub(super) fn get(&mut self, path: &str, stamp: FileStamp) -> Option<Arc<[u8]>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.path == path && entry.stamp == stamp)?;
        let entry = self.entries.remove(index);
        let json = Arc::clone(&entry.json);
        self.entries.push(entry);

        Some(json)
    }

    pub(super) fn insert(&mut self, path: String, stamp: FileStamp, json: Arc<[u8]>) {
        if json.len() > FILE_CACHE_MAX_ENTRY_BYTES {
            return;
        }

        if let Some(index) = self.entries.iter().position(|entry| entry.path == path) {
            let old = self.entries.remove(index);
            self.total_bytes = self.total_bytes.saturating_sub(old.json.len());
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= FILE_CACHE_CAP
                || self.total_bytes.saturating_add(json.len()) > FILE_CACHE_MAX_BYTES)
        {
            let evicted = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.json.len());
        }

        self.total_bytes = self.total_bytes.saturating_add(json.len());
        self.entries.push(CachedFile { path, stamp, json });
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
