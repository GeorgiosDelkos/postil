//! What the engineer has written and not sent, and the files they ticked Viewed, kept in
//! `<config dir>/kept.json` for every window: the page's own storage (`localStorage`) is not
//! shared between two running Postils, and the last to write would drop the other's words.
//!
//! The page says what an entry holds, as text this module does not read. An entry changes only
//! from what the page last read of it ([`change`]), under the file's lock (`kept.lock`), so a
//! window that did not see another's words cannot replace them. A file that cannot be read, or that
//! a newer Postil wrote, is an error and not an empty one: the page would take every word off the
//! screen, and the next change would replace it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::files::{Stored, load_versioned, lock, save_json};

/// The format version this build reads and writes.
const VERSION: u32 = 1;

/// How many entries a store keeps, the last changed: far more than anyone goes back to, and it
/// bounds a file that is read and written whole.
const ENTRIES_KEPT: usize = 200;

/// The most bytes an entry's text has: a long review, or the ticks of some thousand files.
const MAX_TEXT: usize = 1 << 20;

/// What the page keeps, each apart from the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Store {
    /// The engineer's own review of a pull request (`ui/pr-own-review.js`).
    OwnReviews,
    /// Their reply in a conversation on GitHub (`ui/pr-answer.js`).
    Replies,
    /// The files of a pull request they ticked Viewed (`ui/pr-viewed.js`).
    ViewedFiles,
    /// Their comments on what a thread of runs changed (`ui/run-comments.js`).
    RunComments,
}

/// The entries of each store, `(key, text)`, the one changed last at the end.
pub(crate) type Stores = BTreeMap<Store, Vec<(String, String)>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptFile {
    version: u32,
    stores: Stores,
}

/// One change of an entry, as the page asks for it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    store: Store,
    key: String,
    /// The text the page last read, null for none.
    was: Option<String>,
    /// The text to keep, null to forget the entry.
    now: Option<String>,
}

/// What became of a [`Change`].
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct Outcome {
    /// Whether the entry has the new text.
    done: bool,
    /// The text it has, null for none.
    text: Option<String>,
}

/// Everything in `file`, empty when there is none, or one that does not parse.
///
/// # Errors
///
/// [`Error::WriteKept`] when it cannot be read, or is a newer build's.
pub(crate) fn all(file: &Path) -> Result<Stores> {
    // `load_versioned` does not tell a file it cannot read from none.
    if let Err(source) = File::open(file)
        && source.kind() != io::ErrorKind::NotFound
    {
        return Err(failed(file, source));
    }

    match load_versioned::<KeptFile>(file, VERSION) {
        Stored::Current(kept) => Ok(kept.stores),
        Stored::Nothing => Ok(Stores::new()),
        Stored::Newer => Err(failed(file, io::Error::other("a newer Postil wrote it"))),
    }
}

fn failed(file: &Path, source: io::Error) -> Error {
    Error::WriteKept {
        path: file.to_owned(),
        source,
    }
}

/// Makes `change` in `file`, unless another window changed the entry since the page read it: then
/// nothing changes, and the [`Outcome`] has the text to start again from.
///
/// # Errors
///
/// [`Error::BadRequest`] for a text over [`MAX_TEXT`], and [`Error::WriteKept`] when the file
/// cannot be locked, read or written, or is a newer build's.
pub(crate) fn change(file: &Path, change: Change) -> Result<Outcome> {
    let Change {
        store,
        key,
        was,
        now,
    } = change;
    if now.as_ref().is_some_and(|text| text.len() > MAX_TEXT) {
        return Err(Error::BadRequest("this text is too long to keep".into()));
    }

    let lock_file = file.with_extension("lock");
    let _held = lock(&lock_file).map_err(|error| failed(file, error.into()))?;
    let mut stores = all(file)?;

    let entries = stores.entry(store).or_default();
    let at = entries.iter().position(|(name, _)| *name == key);
    let text = at.map(|at| entries[at].1.clone());
    // Also a change whose answer never reached the page, which asks again.
    if text == now {
        return Ok(Outcome { done: true, text });
    }
    if text != was {
        return Ok(Outcome { done: false, text });
    }

    if let Some(at) = at {
        entries.remove(at);
    }
    if let Some(text) = &now {
        entries.push((key, text.clone()));
    }
    let over = entries.len().saturating_sub(ENTRIES_KEPT);
    entries.drain(..over);

    let kept = KeptFile {
        version: VERSION,
        stores,
    };
    save_json(file, &kept).map_err(|source| failed(file, source))?;

    Ok(Outcome {
        done: true,
        text: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn ask(file: &Path, key: &str, was: Option<&str>, now: Option<&str>) -> Outcome {
        let asked = Change {
            store: Store::Replies,
            key: key.to_owned(),
            was: was.map(str::to_owned),
            now: now.map(str::to_owned),
        };

        change(file, asked).unwrap()
    }

    fn outcome(done: bool, text: Option<&str>) -> Outcome {
        Outcome {
            done,
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn a_change_from_what_is_not_kept_any_more_changes_nothing() {
        let dir = TempDir::new("kept-change");
        let file = dir.path().join("kept.json");
        assert_eq!(ask(&file, "a", None, Some("1")), outcome(true, Some("1")));

        // A window that never saw the first text, then the first again with a stale one.
        assert_eq!(ask(&file, "a", None, Some("2")), outcome(false, Some("1")));
        assert_eq!(
            ask(&file, "a", Some("1"), Some("2")),
            outcome(true, Some("2"))
        );
        assert_eq!(ask(&file, "a", Some("1"), None), outcome(false, Some("2")));
        // Asked again, its answer lost.
        assert_eq!(
            ask(&file, "a", Some("1"), Some("2")),
            outcome(true, Some("2"))
        );

        assert_eq!(ask(&file, "b", None, Some("3")), outcome(true, Some("3")));
        assert_eq!(ask(&file, "a", Some("2"), None), outcome(true, None));
        let left = Stores::from([(Store::Replies, vec![("b".to_owned(), "3".to_owned())])]);
        assert_eq!(all(&file).unwrap(), left);
    }

    #[test]
    fn a_store_keeps_the_entries_changed_last() {
        let dir = TempDir::new("kept-many");
        let file = dir.path().join("kept.json");
        for at in 0..ENTRIES_KEPT {
            ask(&file, &at.to_string(), None, Some("x"));
        }
        ask(&file, "0", Some("x"), Some("y"));
        ask(&file, "new", None, Some("x"));

        let kept = &all(&file).unwrap()[&Store::Replies];
        assert_eq!(kept.len(), ENTRIES_KEPT);
        assert_eq!(kept[0].0, "2", "1 was changed longest ago");
        assert_eq!(kept[ENTRIES_KEPT - 2].0, "0");
    }

    #[test]
    fn a_newer_postil_s_file_is_left_alone() {
        let dir = TempDir::new("kept-newer");
        let file = dir.path().join("kept.json");
        let newer = r#"{"version": 99, "stores": []}"#;
        std::fs::write(&file, newer).unwrap();
        assert!(matches!(all(&file), Err(Error::WriteKept { .. })));

        let asked = Change {
            store: Store::OwnReviews,
            key: "a".to_owned(),
            was: None,
            now: Some("1".to_owned()),
        };
        assert!(matches!(change(&file, asked), Err(Error::WriteKept { .. })));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
    }
}
