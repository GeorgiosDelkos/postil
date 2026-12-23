//! Resolving a pull request's merge conflicts with its base branch.
//!
//! Postil starts the merge itself, in the thread's worktree and before the agent's turn (`git
//! merge --no-commit`), and concludes it with the commit every turn ends with
//! ([`Repo::commit_all`]). The agent edits the conflicted files and runs the checks, and never
//! runs `git merge`: a pipeline's agent is refused it (`events.rs`, `forbid_merge`), and a
//! turn that had to ask for it could not resolve anything.
//!
//! Asking for it goes to the thread that already holds the pull request, as a follow-up
//! ([`Runner::resolve_pull_request_conflicts`]). With no such thread, one run of one
//! implementing stage starts, whatever lane is chosen ([`Runner::resolve_conflicts`]): never
//! a lane's reviewers, judge, plan or gate.
//!
//! While a merge Postil started is under way, a note beside the worktree's git files names
//! the commit merged and the paths the merge stopped on ([`MergeNote`]). It is how a later
//! turn tells Postil's merge from one made by hand: only Postil's is carried over a turn's
//! start, checked at its end, and gone on with when conflict resolution is asked for again.
//! The note goes with the worktree, and one whose merge is gone is dropped where it is found.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Runner;
use super::pipeline::{PipelineRun, StartPipelineRequest};
use super::slots::Pending;
use crate::error::{Error, Result, error_chain};
use crate::github;
use crate::lane::{StageKind, WorkKind};
use crate::repo::{MergeStart, Repo};
use crate::review::one_line;
use crate::run::log::Header;
use crate::settings::{Settings, TeamMemory};
use crate::standards;
use crate::sync::lock;
use crate::thread::{self, Mode, PullState, State, Thread};

/// How a conflict follow-up's text starts; where the merge stands follows.
pub(super) const CONFLICT_OPENER: &str = "Postil started merging the base branch into this pull request's branch, and the merge \
     stopped on conflicts.";

/// The note's file, in the worktree's own git files ([`Repo::postil_dir`]).
const NOTE_FILE: &str = "merge.json";

/// How many conflicted paths a failure names; the rest are counted. Arbitrary: enough to
/// recognise them in a line of the page.
const NAMED_PATHS: usize = 8;

/// How long git writes a conflict marker with no `conflict-marker-size` attribute.
const fn usual_marker() -> usize {
    7
}

/// The merge Postil started in a worktree and has not seen concluded.
#[derive(Debug, Serialize, Deserialize)]
struct MergeNote {
    /// The commit being merged in.
    base: String,
    /// The commit the merge started on, and the branch checked out then: where the worktree
    /// is put back when the merge is taken out of Postil's hands ([`standing`]).
    head: String,
    branch: String,
    /// The paths the merge stopped on.
    paths: Vec<NotedPath>,
}

/// One path a merge stopped on.
#[derive(Debug, Serialize, Deserialize)]
struct NotedPath {
    path: String,
    /// Whether git wrote conflict markers in the file. Only such a file is resolved by
    /// editing alone: one deleted on a side, or binary, has none to remove.
    marked: bool,
    /// Whether a side's own content has a line that reads as a marker (a test fixture, a
    /// document about merging). The file then cannot say whether it is resolved: the agent's
    /// `git add` does.
    #[serde(default)]
    own: bool,
    /// Whether a side's own content has a line of `=` as long as a marker (a heading's
    /// underline): such a line is then not taken for the one between a conflict's sides.
    #[serde(default)]
    bars: bool,
    /// How long git wrote the markers of this path ([`Repo::conflict_marker_size`]).
    #[serde(default = "usual_marker")]
    size: usize,
}

impl NotedPath {
    /// What git left at `path` when the merge of `tree` stopped on it.
    fn of(tree: &Repo, path: &str) -> Self {
        let size = tree.conflict_marker_size(path);
        let mut sides = Markers::default();
        for stage in [2, 3] {
            if let Some(content) = tree.conflict_side(stage, path) {
                let found = Markers::in_bytes(&content, size);
                sides.sides |= found.sides;
                sides.bars |= found.bars;
            }
        }

        Self {
            path: path.to_owned(),
            marked: Markers::in_file(tree.root(), path, size).sides,
            own: sides.sides,
            bars: sides.bars,
            size,
        }
    }

    /// Whether the file still holds a conflict git wrote, as far as its content can say.
    fn conflicted(&self, root: &Path) -> bool {
        if self.own {
            return false;
        }
        let found = Markers::in_file(root, &self.path, self.size);
        found.sides || (found.bars && !self.bars)
    }

    /// Whether the agent resolved this path by editing alone, with no `git add`: Postil then
    /// marks it resolved. Never a path whose resolution the file cannot show.
    fn resolved_by_editing(&self, root: &Path) -> bool {
        self.marked && !self.own && is_plain_file(&root.join(&self.path)) && !self.conflicted(root)
    }
}

/// The conflict marker lines a content holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Markers {
    /// A line that opens or closes a conflict, or starts its common ancestor: the marker's
    /// character repeated, then a space or the line's end.
    sides: bool,
    /// A line of `=` alone, as long as a marker: what stands between a conflict's two sides.
    bars: bool,
}

impl Markers {
    fn in_bytes(bytes: &[u8], size: usize) -> Self {
        let mut found = Self::default();
        for line in bytes.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(&first) = line.first() else {
                continue;
            };
            let run = line.iter().take_while(|&&byte| byte == first).count();
            if run != size {
                continue;
            }

            match (first, line.get(size)) {
                (b'<' | b'>' | b'|', None | Some(b' ')) => found.sides = true,
                (b'=', None) => found.bars = true,
                _ => {}
            }
        }
        found
    }

    /// Those of the file at `path` under `root`. A folder, a link or a missing file has none.
    fn in_file(root: &Path, path: &str, size: usize) -> Self {
        let file = root.join(path);
        if !is_plain_file(&file) {
            return Self::default();
        }

        fs::read(&file).map_or_else(|_| Self::default(), |bytes| Self::in_bytes(&bytes, size))
    }
}

/// Whether `path` is a file itself, and no link to one.
fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Whether `id` reads as a commit's full or shortened object id.
fn is_object_id(id: &str) -> bool {
    id.len() >= 7 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl MergeNote {
    fn file(tree: &Repo) -> PathBuf {
        tree.postil_dir().join(NOTE_FILE)
    }

    /// The note of `tree`'s worktree; `None` with none, or one that cannot be read or that
    /// names what no note of Postil's does: a path outside the worktree, or a commit that is
    /// no object id. Its paths and commits go to git and to the file system as they are.
    fn read(tree: &Repo) -> Option<Self> {
        let note: Self = serde_json::from_slice(&fs::read(Self::file(tree)).ok()?).ok()?;
        let inside = |noted: &NotedPath| {
            let path = Path::new(&noted.path);
            !noted.path.is_empty()
                && path
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
        };

        let named = !note.branch.is_empty() && !note.branch.starts_with('-');

        (is_object_id(&note.base)
            && is_object_id(&note.head)
            && named
            && note.paths.iter().all(inside))
        .then_some(note)
    }

    /// Writes the note whole or not at all: to a file beside it first, then renamed over it.
    fn write(&self, tree: &Repo) -> Result<()> {
        let file = Self::file(tree);
        let beside = file.with_extension("json.new");
        let written = fs::create_dir_all(tree.postil_dir())
            .and_then(|()| {
                fs::write(
                    &beside,
                    serde_json::to_vec(self).expect("a merge note is plain JSON"),
                )
            })
            .and_then(|()| fs::rename(&beside, &file));

        written.map_err(|source| Error::WriteWorktree { path: file, source })
    }

    fn forget(tree: &Repo) {
        fs::remove_file(Self::file(tree)).ok();
    }

    /// The noted paths whose file still holds a conflict git wrote.
    fn conflicted(&self, tree: &Repo) -> Vec<String> {
        self.paths
            .iter()
            .filter(|noted| noted.conflicted(tree.root()))
            .map(|noted| noted.path.clone())
            .collect()
    }

    /// The paths still to resolve: those unmerged in the index, and those whose file still
    /// holds conflict markers though the index says resolved (`git add` of a file not
    /// edited), which a commit would put in the branch.
    fn open_paths(&self, tree: &Repo) -> Result<Vec<String>> {
        let mut open = tree.unmerged_paths()?;
        open.extend(self.conflicted(tree));
        open.sort_unstable();
        open.dedup();

        Ok(open)
    }
}

/// Where the merge a worktree's note names stands.
#[derive(Debug)]
enum Standing {
    /// No note: no merge of Postil's. A merge under way then is one made by hand.
    None,
    /// Under way, as Postil started it.
    UnderWay(MergeNote),
    /// Committed since, with no conflict left in the noted paths.
    Merged,
    /// Taken out of Postil's hands and not merged (an abort, `git reset`, `git stash`), of
    /// commit `base`. `kept` is the ref that holds what was in the worktree, when it was put
    /// back and held anything ([`Repo::keep_worktree`]).
    TakenBack { base: String, kept: Option<String> },
    /// Committed with conflict markers left in `paths`, and taken back for it.
    Spoiled {
        paths: Vec<String>,
        kept: Option<String>,
    },
}

impl Standing {
    /// The ref that holds what was in the worktree, when Postil put it back and it held
    /// anything.
    fn kept(&self) -> Option<&str> {
        match self {
            Self::TakenBack { kept, .. } | Self::Spoiled { kept, .. } => kept.as_deref(),
            Self::None | Self::UnderWay(_) | Self::Merged => None,
        }
    }
}

/// What a turn or a commit is refused with when the state of Postil's merge cannot be read.
fn unchecked(error: &Error) -> String {
    format!(
        "the merge Postil started could not be checked: {}",
        error_chain(error)
    )
}

/// What a failure or a run's notice says of the ref `kept` holds what was in a worktree
/// Postil put back; nothing with nothing kept.
fn kept_note(kept: Option<&str>) -> String {
    kept.map_or_else(String::new, |kept| {
        format!(
            " What was in the worktree is kept at `{kept}`, on no branch: `git checkout {kept} \
             -- <path>` brings a file back"
        )
    })
}

/// Reads where the merge `tree`'s note names stands, and drops a note that is no longer
/// true, so every caller sees a merge of Postil's under way or none.
///
/// A merge that is gone and not in the branch was taken back by other means than Postil's:
/// `git reset` and `git stash` end a merge and leave its files, conflict markers and the
/// base's new files among them, as ordinary changes the next commit of the worktree would
/// put in the branch. The worktree is then put back to the commit the merge started on. As
/// a turn ends (`turn_end`) that is done whatever is found, since the turn's agent did it.
/// Between turns a commit made since is the engineer's and is kept, unless it holds the
/// markers.
///
/// Nothing is thrown away for good: what cannot be told from a reset's leftovers may be the
/// engineer's own edits, made after aborting the merge by hand. What is in the worktree is
/// kept under a ref first ([`Repo::keep_worktree`]), which the outcome names.
///
/// # Errors
///
/// The git errors; the note is then kept, for the next caller to settle, and the worktree
/// is left as it is when what it holds could not be kept.
fn standing(tree: &Repo, turn_end: bool) -> Result<Standing> {
    let Some(note) = MergeNote::read(tree) else {
        return Ok(Standing::None);
    };
    match tree.merge_head()? {
        Some(merging) if merging == note.base => return Ok(Standing::UnderWay(note)),
        Some(_) => {
            // Another merge, started by hand since: the note is of one that is gone.
            MergeNote::forget(tree);

            return Ok(Standing::None);
        }
        None => {}
    }

    let head = tree.head()?.ok_or(Error::NoCommit)?;
    let merged = tree.is_ancestor(&note.base, &head)?;
    let spoiled = note.conflicted(tree);
    if merged && spoiled.is_empty() {
        MergeNote::forget(tree);

        return Ok(Standing::Merged);
    }

    let mut kept = None;
    if turn_end || merged || head == note.head || !spoiled.is_empty() {
        kept = tree.keep_worktree(&note.head, &note.branch)?;
        tree.reset_to(&note.branch, &note.head)?;
    }

    MergeNote::forget(tree);

    Ok(if merged {
        Standing::Spoiled {
            paths: spoiled,
            kept,
        }
    } else {
        Standing::TakenBack {
            base: note.base,
            kept,
        }
    })
}

/// Where a merge of the base branch stands once Postil has readied a worktree for it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Prepared {
    /// The merge is under way and stopped on `paths`. `started` when this call started it,
    /// rather than found it left by an earlier turn.
    Conflicts { paths: Vec<String>, started: bool },
    /// The merge is committed, at this commit: it applied with no conflict, or an earlier
    /// turn had resolved every path.
    Merged(String),
    /// The branch had the base already: there was nothing to merge.
    UpToDate,
}

/// The message of the commit that concludes a merge of `base`, the branch `label` names.
fn merge_message(label: &str, base: &str) -> String {
    format!(
        "Postil: merge {} ({base}) into the pull request's branch",
        one_line(label)
    )
}

/// Readies `tree`, a thread's worktree, for the agent that resolves the conflicts of merging
/// commit `base` (the branch `label`): commits what was left there, then starts the merge and
/// notes it. A merge of Postil's still under way from an earlier turn is gone on with as it
/// is, whatever `base` is now: its resolutions are kept, and a base that moved since is
/// merged by asking again once this one is committed.
///
/// # Errors
///
/// [`Error::BadRequest`] for a merge under way that Postil did not start; the git errors, a
/// merge that could not start then taken back ([`Repo::merge_no_commit`]).
#[cfg(test)]
fn prepare(tree: &Repo, base: &str, label: &str) -> Result<Prepared> {
    prepare_saying(tree, base, label, &mut None)
}

/// [`prepare`], with `said` set to what the asker is to be told when a merge that was gone
/// had the worktree put back first: where what it held is kept ([`standing`]).
fn prepare_saying(
    tree: &Repo,
    base: &str,
    label: &str,
    said: &mut Option<String>,
) -> Result<Prepared> {
    let mut concluded = false;
    let stood = standing(tree, false)?;
    if let Some(kept) = stood.kept() {
        *said = Some(format!(
            "A merge Postil had started earlier was no longer under way in the worktree, so \
             Postil put it back to the commit that merge started on first.{}.",
            kept_note(Some(kept))
        ));
    }

    if let Standing::UnderWay(note) = stood {
        let open = note.open_paths(tree)?;
        if !open.is_empty() {
            return Ok(Prepared::Conflicts {
                paths: open,
                started: false,
            });
        }

        tree.commit_all(&merge_message(label, &note.base))?;
        concluded = true;
    } else if tree.has_merge_head()? {
        return Err(Error::BadRequest(
            "the worktree has an unfinished merge Postil did not start: commit or abort it \
             there (`git merge --abort`), then resolve the conflicts again"
                .to_owned(),
        ));
    } else {
        // git refuses a merge over changes it would overwrite, and the commit that concludes
        // it must hold the merge alone.
        tree.commit_all("Postil: work left in the worktree before merging the base branch")?;
    }

    MergeNote::forget(tree);

    let head = tree.head()?.ok_or(Error::NoCommit)?;
    if tree.is_ancestor(base, &head)? {
        return Ok(if concluded {
            Prepared::Merged(head)
        } else {
            Prepared::UpToDate
        });
    }

    let branch = tree.branch()?;

    match tree.merge_no_commit(base)? {
        MergeStart::UpToDate => Ok(Prepared::UpToDate),
        MergeStart::Clean => Ok(Prepared::Merged(
            tree.commit_all(&merge_message(label, base))?,
        )),
        MergeStart::Conflicts(paths) => {
            let note = MergeNote {
                base: base.to_owned(),
                head,
                branch,
                paths: paths.iter().map(|path| NotedPath::of(tree, path)).collect(),
            };
            if let Err(error) = note.write(tree) {
                // Without its note the merge would read as one made by hand, which no turn
                // carries on with.
                tree.abort_merge().ok();

                return Err(error);
            }
            Ok(Prepared::Conflicts {
                paths,
                started: true,
            })
        }
    }
}

/// `paths` as a failure names them: the first few, then how many more.
fn named(paths: &[String]) -> String {
    let shown: Vec<String> = paths
        .iter()
        .take(NAMED_PATHS)
        .map(|path| one_line(path))
        .collect();
    let more = paths.len().saturating_sub(NAMED_PATHS);
    if more == 0 {
        shown.join(", ")
    } else {
        format!("{}, and {more} more", shown.join(", "))
    }
}

/// The commit a run starts from in `tree` when a merge of Postil's waits there with paths
/// still to resolve: `HEAD`, since nothing can be committed until they are. None when the
/// worktree is to be committed as any other, a note whose merge is gone settled first
/// ([`standing`]): the run is then told when that put the worktree back.
///
/// # Errors
///
/// [`Error::BadRequest`] for a run that only reads: its edits are undone by going back to
/// the commit it started from, which would take the merge with them.
pub(super) fn waits_at(tree: &Repo, header: &Header) -> Result<Waits> {
    let note = match standing(tree, false)? {
        Standing::UnderWay(note) => note,
        stood => {
            let notice = stood.kept().map(|kept| {
                format!(
                    "a merge of the base branch that Postil had started was no longer under \
                     way in the worktree, so Postil put it back to the commit the merge \
                     started on before this run.{}",
                    kept_note(Some(kept))
                )
            });

            return Ok(Waits { head: None, notice });
        }
    };

    let open = note.open_paths(tree)?;
    if open.is_empty() {
        return Ok(Waits::default());
    }

    if header.only_reads() || header.remember.is_some() {
        return Err(Error::BadRequest(format!(
            "a merge of the base branch is under way in the thread's worktree, with \
             conflicts left in {}: resolve them first",
            named(&open)
        )));
    }

    Ok(Waits {
        head: Some(tree.head()?.ok_or(Error::NoCommit)?),
        notice: None,
    })
}

/// What [`waits_at`] found as a run starts.
#[derive(Debug, Default)]
pub(super) struct Waits {
    /// The commit the run starts from, when a merge of Postil's waits with paths to resolve.
    pub(super) head: Option<String>,
    /// What the run is to say of a merge that was gone: the worktree was put back, and where
    /// what it held is kept.
    pub(super) notice: Option<String>,
}

/// Why the merge Postil started in `tree` cannot be committed as a turn that ended well ends
/// there, or `None` when the turn's commit is to go on: with no merge of Postil's, or with
/// every path resolved. A path whose markers the agent removed without `git add` is marked
/// resolved here, so only what is still conflicted stands in the way. A merge still under
/// way is left so, with nothing committed, for the next turn to go on with; one the turn
/// took back or committed with its markers is undone to the commit it started on
/// ([`standing`]).
pub(super) fn unfinished(tree: &Repo) -> Option<String> {
    conclude(tree).unwrap_or_else(|error| Some(unchecked(&error)))
}

/// [`unfinished`], with why the merge could not be checked as the error.
fn conclude(tree: &Repo) -> Result<Option<String>> {
    let again = "Postil put the worktree back to the commit the merge started on: resolve \
                 the conflicts again to start it over";
    let note = match standing(tree, true)? {
        Standing::UnderWay(note) => note,
        Standing::None | Standing::Merged => return Ok(None),
        Standing::TakenBack { base, kept } => {
            return Ok(Some(format!(
                "the merge of {base} that Postil started was taken back during the turn (an \
                 abort, `git reset` or `git stash`), so the conflicts are not resolved. \
                 {again}.{}",
                kept_note(kept.as_deref())
            )));
        }
        Standing::Spoiled { paths, kept } => {
            return Ok(Some(format!(
                "the merge was committed during the turn with conflict markers left in {}. \
                 {again}.{}",
                named(&paths),
                kept_note(kept.as_deref())
            )));
        }
    };

    let unmerged = tree.unmerged_paths()?;
    let resolved: Vec<String> = note
        .paths
        .iter()
        .filter(|noted| unmerged.contains(&noted.path) && noted.resolved_by_editing(tree.root()))
        .map(|noted| noted.path.clone())
        .collect();
    tree.stage(&resolved)?;

    let open = note.open_paths(tree)?;
    if open.is_empty() {
        return Ok(None);
    }

    let (count, verb) = if open.len() == 1 {
        ("1 path".to_owned(), "is")
    } else {
        (format!("{} paths", open.len()), "are")
    };

    Ok(Some(format!(
        "the merge is not finished: {count} {verb} still conflicted ({}). Nothing was \
         committed, and the merge is left under way in the worktree: resolve the conflicts \
         again to go on with it, or take the merge back",
        named(&open)
    )))
}

/// Why a commit of everything in `tree` must not be made now: a merge Postil started waits
/// there with paths still to resolve, one of them marked resolved with its conflict markers
/// in it perhaps, which the commit would put in the branch. A turn that ends well is checked
/// before its commit ([`unfinished`]); this keeps the commit of one stopped by force out too,
/// and settles a merge that turn took back ([`standing`]), whose leftovers must not be
/// committed either. A merge git cannot be asked about blocks the commit too.
pub(super) fn blocks_commit(tree: &Repo) -> Option<String> {
    let open = standing(tree, true).and_then(|stood| match stood {
        Standing::UnderWay(note) => note.open_paths(tree),
        _ => Ok(Vec::new()),
    });

    match open {
        Ok(open) if open.is_empty() => None,
        Ok(open) => Some(format!("unresolved merge conflicts in {}", named(&open))),
        Err(error) => Some(unchecked(&error)),
    }
}

/// Whether the worktree at `path` may have a note, read from its files alone: no git runs
/// for the worktrees that have none, which is nearly all of them at any time.
fn noted(path: &Path) -> bool {
    let Ok(pointer) = fs::read_to_string(path.join(".git")) else {
        // The repository's own folder, or none: a thread's worktree is a linked one.
        return path.join(".git").join("postil").join(NOTE_FILE).is_file();
    };
    pointer
        .trim()
        .strip_prefix("gitdir: ")
        .is_some_and(|dir| Path::new(dir).join("postil").join(NOTE_FILE).is_file())
}

/// Whether a merge Postil started is in the worktree at `path`, for the agent working
/// there: it is then refused the git commands that would take the merge out of Postil's
/// hands or commit it ([`super::events`]). Read without settling anything, as the agent is at
/// work: a note whose merge is gone still counts, since the turn that took it back is failed
/// at its end, and only a merge of another commit, made by hand since, does not.
pub(super) fn merging_in(path: &Path) -> bool {
    noted(path)
        && Repo::open(path).is_ok_and(|tree| {
            MergeNote::read(&tree).is_some_and(|note| {
                tree.merge_head()
                    .map_or(true, |merging| merging.is_none_or(|oid| oid == note.base))
            })
        })
}

/// The paths still conflicted in the merge Postil started in the worktree at `path`, for the
/// page; `None` with no such merge under way. Reads only.
pub(super) fn under_way_in(path: &Path) -> Option<Vec<String>> {
    if !noted(path) {
        return None;
    }

    let tree = Repo::open(path).ok()?;
    let note = MergeNote::read(&tree)?;
    if tree.merge_head().ok()?.as_deref() != Some(note.base.as_str()) {
        return None;
    }

    note.open_paths(&tree).ok()
}

/// Takes back the merge Postil started in `tree` (`git merge --abort`), its resolutions with
/// it, and forgets its note. Whether there was one: a merge made by hand is left alone.
/// With `keep`, the half-merged files are kept under a ref first ([`Repo::keep_worktree`]):
/// the resolutions made so far are a turn's work, and are not thrown away for good unless
/// the thread itself is.
///
/// # Errors
///
/// The git errors; the merge is then left under way.
pub(super) fn take_back(tree: &Repo, keep: bool) -> Result<bool> {
    let Standing::UnderWay(note) = standing(tree, false)? else {
        return Ok(false);
    };
    if keep {
        tree.keep_worktree(&note.head, &note.branch)?;
    }

    tree.abort_merge()?;
    MergeNote::forget(tree);

    Ok(true)
}

/// Drops the note of a merge that is no longer under way in `tree`, once a commit of the
/// worktree may have concluded it.
pub(super) fn settle(tree: &Repo) {
    standing(tree, false).ok();
}

/// Whether a merge Postil started is still under way in `tree` as its turn ends asking for
/// a decision: it is then kept as it is, with nothing committed, for the turn that answers.
/// So is one that could not be checked, or put back once the turn took it out of Postil's
/// hands: undoing the turn's edits could throw away its resolutions, kept under no ref.
pub(super) fn kept_for_decision(tree: &Repo) -> bool {
    matches!(standing(tree, true), Ok(Standing::UnderWay(_)) | Err(_))
}

/// What the agent is told of the paths a merge stopped on, as a list.
fn listed(paths: &[String]) -> String {
    let mut list = String::new();
    for path in paths {
        list.push_str("- `");
        list.push_str(&one_line(path));
        list.push_str("`\n");
    }
    list
}

/// What the agent does about the conflicts, and what it leaves to Postil: the same in a
/// follow-up and in a pipeline's stage.
pub(crate) const CONFLICT_RULES: &str = "Resolve each conflict in its file, keeping the intent \
     of both sides: what this pull request changes, and what the base branch changed since. \
     Remove every conflict marker. When a path is resolved, mark it with `git add <path>`, or \
     with `git rm <path>` when the resolution is to delete it. Then run the project's relevant \
     checks and tests, and fix what the merge broke.\n\n\
     Do not run `git merge`, `git rebase`, `git commit`, `git reset`, `git stash`, \
     `git cherry-pick` or `git revert`, and do not switch branches: Postil started the merge, \
     refuses what would end it, and commits it when your turn ends, once no path is left \
     conflicted. `git checkout --ours <path>` and `git checkout --theirs <path>` take one \
     side of a path.";

/// The conflict follow-up's text: the merge Postil started of commit `base`, the branch
/// `label`, and the `paths` it stopped on.
fn follow_up_prompt(label: &str, base: &str, paths: &[String], started: bool) -> String {
    let stands = if started {
        "is under way in this worktree and not committed"
    } else {
        "is still under way in this worktree from an earlier turn, which did not finish it"
    };
    format!(
        "{CONFLICT_OPENER} The merge of `{}` (commit `{base}`) {stands}.\n\n\
         Conflicted paths:\n{}\n{CONFLICT_RULES} If a conflict needs a product or design \
         decision that is not yours to make, leave that path conflicted and say which and \
         why: the turn then ends as failed with the merge still under way, and the engineer \
         decides whether to go on with it or take it back. Summarize how you resolved each path.",
        one_line(label),
        listed(paths),
    )
}

/// What a pipeline's implementing stage is told once Postil has readied its worktree: where
/// the merge stands, after the stage's own prompt, which says the list comes last.
fn stage_note(prepared: &Prepared) -> String {
    match prepared {
        Prepared::Conflicts { paths, .. } => format!(
            "\n\nThe merge Postil started stopped on these conflicted paths:\n{}",
            listed(paths)
        ),
        Prepared::Merged(commit) => format!(
            "\n\nThe merge Postil started applied with no conflict and is committed \
             (`{commit}`): no path is conflicted. Run the project's relevant checks and tests \
             on the merged code, and fix what the merge broke.\n"
        ),
        // Refused before the agent starts ([`Runner::merge_for_stage`]).
        Prepared::UpToDate => String::new(),
    }
}

/// What asking to merge commit `base`, the branch `label`, into a branch that has it already
/// is answered: nothing was merged, whoever asked. `whose` names the branch.
pub(super) fn has_base_already(whose: &str, label: &str, base: &str) -> String {
    format!(
        "{whose} has {} ({base}) already: there is nothing to merge. Push the thread's commits \
         if GitHub still shows conflicts",
        one_line(label)
    )
}

/// What asking to resolve a pull request's conflicts started.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ConflictRun {
    /// A follow-up in the thread that holds the pull request, once its merge is started.
    #[serde(rename_all = "camelCase")]
    FollowUp { thread: String, latest_run: String },
    /// A run of one implementing stage in a new thread: no thread held the pull request.
    Pipeline(Box<PipelineRun>),
}

impl Runner {
    /// Resolves the merge conflicts of the pull request `request` names with the least that
    /// does it: a follow-up in the open thread that already pushes to it
    /// ([`Runner::resolve_pull_request_conflicts`]), or, with no such thread (another's pull
    /// request, or one whose thread was ended), one run of the implementing stage of the
    /// request's lane in a new thread. Never the lane's other stages.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] for an issue; as [`Runner::resolve_pull_request_conflicts`] and
    /// [`Runner::start_pipeline`].
    pub(crate) fn resolve_conflicts(
        self: &Arc<Self>,
        mut request: StartPipelineRequest,
        settings: &Settings,
    ) -> Result<ConflictRun> {
        if request.kind != WorkKind::PullRequest {
            return Err(Error::BadRequest(
                "only a pull request has merge conflicts to resolve".to_owned(),
            ));
        }

        if let Some(thread) = self.writable_thread_of(request.number, &request.url)? {
            let latest_run = self.latest_turn(&thread.id)?;
            // The base GitHub names now: a pull request retargeted since its thread started
            // merges into another branch than the thread recorded.
            let base = request.base_branch.as_deref();
            self.resolve_pull_request_conflicts(&thread.id, &latest_run, base, settings)?;

            return Ok(ConflictRun::FollowUp {
                thread: thread.id,
                latest_run,
            });
        }

        request.writable_pr = true;
        request.resolve_conflicts = true;
        request.conflicts_only = true;

        // One stage, which merges, resolves and verifies: no plan to follow, no gate, and
        // no failing check to fix beside it.
        request.stage_overrides.clear();
        request.approved_plan = None;
        request.human_gate = Some(false);
        request.extra_instructions = None;
        request.ci_context = None;
        request.ci_context_head = None;

        // Nor an earlier reading of the item, which is of what it asks, not of the conflict.
        request.evaluation = None;

        self.start_pipeline(request, settings)
            .map(|pipeline| ConflictRun::Pipeline(Box::new(pipeline)))
    }

    /// The open thread whose pull request is the one at `url`, number `number`, and whose
    /// runs may change files: the one a conflict follow-up goes to. The one that ran last when
    /// there are several. Told by the address when the request gives one, since a fork's pull
    /// request and the repository's own can have one number; by the number alone otherwise.
    fn writable_thread_of(&self, number: u64, url: &str) -> Result<Option<Thread>> {
        let address = |url: &str| url.trim().trim_end_matches('/').to_ascii_lowercase();
        let asked = address(url);
        Ok(thread::all(&self.repo)?
            .into_iter()
            .filter(|thread| {
                thread.mode == Mode::Work
                    && !thread.state.ended()
                    && thread.pull_request.as_ref().is_some_and(|pull| {
                        pull.state == PullState::Open
                            && github::pr_number_from_url(&pull.url) == Some(number)
                            && (asked.is_empty() || address(&pull.url) == asked)
                    })
            })
            .max_by_key(|thread| thread.last_run))
    }

    /// The latest turn of thread `thread_id`, which a follow-up follows: its newest run that
    /// is a turn of it, a pipeline's stage or a follow-up, and no review or draft beside it.
    fn latest_turn(&self, thread_id: &str) -> Result<String> {
        for id in self.ids()? {
            let is_turn = self
                .header_by_id(&id)
                .is_ok_and(|header| !header.is_side_run());
            if is_turn && self.root_run_id(&id).ok().as_deref() == Some(thread_id) {
                return Ok(id);
            }
        }

        Err(Error::BadRequest(format!(
            "{thread_id} has no run to follow up"
        )))
    }

    /// The remote and the branch there that thread `thread`'s pull request merges into, as a
    /// push to it works them out (`Runner::check_pushing`): the base GitHub named to a pull
    /// request's pipeline, else the branch the thread started from. No remote when the
    /// repository has none: the base is then the local branch. `current`, the base the Hub
    /// read from GitHub for this request, comes before both when it is given.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when none names a branch; the git errors.
    pub(super) fn pull_base(
        &self,
        thread: &Thread,
        current: Option<&str>,
    ) -> Result<(Option<String>, String)> {
        let named = current.map(str::to_owned).or_else(|| {
            self.pipeline_or_on_disk(&thread.id)
                .filter(|pipeline| pipeline.kind == WorkKind::PullRequest)
                .and_then(|pipeline| pipeline.base_branch)
        });
        let local = named
            .or_else(|| thread.base.clone())
            .filter(|base| !base.trim().is_empty())
            .ok_or_else(|| {
                Error::BadRequest(format!(
                    "{} does not say which branch its pull request merges into",
                    thread.id
                ))
            })?;
        Ok(match self.repo.upstream(&local)? {
            Some(upstream) => (Some(upstream.remote), upstream.branch),
            None => (self.repo.default_remote()?, local),
        })
    }

    /// Starts, or goes on with, the merge of commit `base` (the branch `label`) in thread
    /// `id`'s worktree ([`prepare`]), which is made again first when the thread was evicted.
    /// The caller holds the thread's lock. A merge that needed no agent moves the thread's
    /// tip to its commit, as a turn's last commit does. With it comes what the asker is to
    /// be told of a worktree that was put back first ([`prepare_saying`]).
    ///
    /// # Errors
    ///
    /// As [`Runner::open_thread`], [`thread::make`] and [`prepare`].
    pub(super) fn merge_base_into_thread(
        &self,
        id: &str,
        base: &str,
        label: &str,
    ) -> Result<(Prepared, Option<String>)> {
        let (thread, opened) = self.open_thread_with_repo(id, true)?;
        let tree = if let Some(tree) = opened {
            tree
        } else {
            // Evicted: its worktree is made again on its branch, as its next run would.
            let home = self.home.as_deref().ok_or(Error::NoHome)?;

            self.free_disk(id)?;

            let skipped = thread::make(&self.repo, &thread)?;
            thread::update(&self.repo, id, |stored| {
                stored.state = State::Open;
                stored.skipped = skipped;
            })?;
            thread::open(&self.repo, home, &thread)?
        };

        thread::check_commits_to(&tree, &thread)?;
        thread::check_can_commit(&tree, &thread)?;

        let mut said = None;
        let prepared = prepare_saying(&tree, base, label, &mut said)?;

        // The branch moved, by the commit of what was left or by the merge's: the record
        // follows it, so the push that comes next sends it.
        if let Some(head) = tree.head()? {
            thread::update(&self.repo, id, |stored| stored.tip = head)?;
        }

        Ok((prepared, said))
    }

    /// Takes back the merge this window just started in thread `id`'s worktree, whose
    /// follow-up could not start: a merge left under way with no turn to resolve it would
    /// keep the thread from being pushed or applied.
    pub(super) fn take_back_merge(&self, id: &str) {
        let Some(home) = self.home.as_deref() else {
            return;
        };
        if let Ok(Some(thread)) = thread::find(&self.repo, id)
            && let Ok(tree) = thread::open(&self.repo, home, &thread)
        {
            // Just started, with nothing resolved in it yet.
            take_back(&tree, false).ok();
        }
    }

    /// Takes back the merge Postil started in thread `id`'s worktree and left under way
    /// after a turn that did not finish it: the worktree goes back to the commit the merge
    /// started on, the resolutions made so far with it, and the thread can be pushed, applied,
    /// discarded or evicted again. The engineer's way out when the conflicts are not to be
    /// resolved here after all. The half-merged files are kept under a ref of their own
    /// ([`Repo::keep_worktree`]).
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] with no such merge under way, or while pull request work is;
    /// [`Error::TurnRunning`] while a run of the thread is; as [`Runner::open_thread`].
    pub(crate) fn take_back_conflict_merge(&self, id: &str) -> Result<()> {
        self.refuse_during_pull_work(id)?;

        let _held = self.hold_idle_thread(id)?;
        let (_, opened) = self.open_thread_with_repo(id, true)?;
        if opened.map(|tree| take_back(&tree, true)).transpose()? == Some(true) {
            (self.notify)();

            return Ok(());
        }

        Err(Error::BadRequest(format!(
            "no merge Postil started is under way in {id}"
        )))
    }

    /// Takes back the merge Postil started in `thread`'s worktree, if one is under way, before
    /// the thread is discarded, deleted or evicted: its unfinished merge would otherwise
    /// refuse each of them ([`thread::check`]), and the thread would keep its worktree for
    /// good. The caller holds the thread's lock. A merge made by hand is left, and refused.
    /// `keep` when the thread lives on (an eviction): the half-merged files are then kept
    /// under a ref, and the merge is left where they could not be.
    pub(super) fn drop_merge(&self, thread: &Thread, keep: bool) {
        if let Some(home) = self.home.as_deref()
            && thread.path.is_dir()
            && noted(&thread.path)
            && let Ok(tree) = thread::open(&self.repo, home, thread)
        {
            take_back(&tree, keep).ok();
        }
    }

    /// The conflict follow-up's prompt for a merge that stopped on `paths`, with the
    /// engineering standards block a follow-up of Postil's carries.
    pub(super) fn conflict_prompt(
        &self,
        label: &str,
        base: &str,
        prepared: (&[String], bool),
        (untrusted, memory): (bool, TeamMemory),
    ) -> String {
        let (paths, started) = prepared;
        let guidance = self.guidance(standards::Role::FixCi, untrusted, memory);

        standards::attach_to_prompt(
            &follow_up_prompt(label, base, paths, started),
            standards::Role::FixCi,
            &guidance,
        )
    }

    /// The base commit Postil merges before run `run_id`, when it is the implementing stage
    /// of thread `thread_id`'s pipeline and that pipeline resolves a pull request's
    /// conflicts; with the base branch's name, for the merge's commit.
    fn stage_merge(&self, thread_id: &str, run_id: &str) -> Option<(String, String)> {
        let map = lock(&self.pipelines);
        let pipeline = map.get(thread_id)?;
        if !pipeline.resolve_conflicts {
            return None;
        }

        let stage = pipeline.stages.get(pipeline.current_stage)?;
        if stage.kind != StageKind::Implement
            || stage.read_only
            || stage.run_id.as_deref() != Some(run_id)
        {
            return None;
        }

        let base = pipeline.conflict_base_oid.clone()?;
        let label = pipeline
            .base_branch
            .clone()
            .unwrap_or_else(|| "the base branch".to_owned());

        Some((base, label))
    }

    /// Starts the merge a conflict-resolving pipeline's implementing stage works on, on the
    /// stage's start thread once its worktree is there and before its agent starts, and adds
    /// where the merge stands to the prompt the agent gets. Does nothing for any other run.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`], saying why the stage cannot start: the merge could not be
    /// started ([`Error::NoHome`], [`thread::open`], [`prepare`]), or the branch has the base
    /// already, as [`Runner::resolve_pull_request_conflicts`] says it. The stage then fails
    /// with that, with its worktree as it was.
    pub(super) fn merge_for_stage(&self, pending: &mut Pending) -> Result<()> {
        let run_id = pending.run.state().header.id.clone();
        let Some((base, label)) = self.stage_merge(&pending.thread.id, &run_id) else {
            return Ok(());
        };

        let mut said = None;
        let prepared = (|| {
            let home = self.home.as_deref().ok_or(Error::NoHome)?;
            let tree = thread::open(&self.repo, home, &pending.thread)?;
            thread::check_commits_to(&tree, &pending.thread)?;
            thread::check_can_commit(&tree, &pending.thread)?;

            prepare_saying(&tree, &base, &label, &mut said)
        })()
        .map_err(|error| {
            Error::BadRequest(format!(
                "the merge of the base branch could not be started: {}",
                error_chain(&error)
            ))
        })?;

        if let Some(said) = said {
            pending.run.state().problem.get_or_insert(said);
        }

        if prepared == Prepared::UpToDate {
            return Err(Error::BadRequest(has_base_already(
                "the pull request's branch",
                &label,
                &base,
            )));
        }

        pending.prompt.text.push_str(&stage_note(&prepared));

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::testing::TempDir;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A repository on `feature`, where `a.txt` says "ours" and `gone.txt` is deleted, and
    /// the commit of `upstream`, where `a.txt` says "theirs", `gone.txt` is changed and
    /// `added.txt` is new: a merge of it stops on the first two, with markers in `a.txt` alone.
    fn parted(name: &str) -> (TempDir, Repo, String) {
        let dir = TempDir::new(name);
        let root = dir.path();
        git(root, &["init", "--quiet", "-b", "trunk"]);
        git(root, &["config", "user.name", "Postil Test"]);
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        );
        fs::write(root.join("a.txt"), "base\n").unwrap();
        fs::write(root.join("gone.txt"), "base\n").unwrap();

        let repo = Repo::open(root).unwrap();
        repo.commit_all("base").unwrap();
        git(root, &["checkout", "--quiet", "-b", "upstream"]);
        fs::write(root.join("a.txt"), "theirs\n").unwrap();
        fs::write(root.join("gone.txt"), "changed\n").unwrap();
        fs::write(root.join("added.txt"), "added\n").unwrap();
        let theirs = repo.commit_all("theirs").unwrap();

        git(root, &["checkout", "--quiet", "-b", "feature", "trunk"]);
        fs::write(root.join("a.txt"), "ours\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        repo.commit_all("ours").unwrap();

        (dir, repo, theirs)
    }

    /// The ref a failure or a notice says the worktree's files are kept at.
    fn kept_in(said: &str) -> String {
        let (_, after) = said
            .split_once("is kept at `")
            .unwrap_or_else(|| panic!("no ref named: {said}"));
        after.split('`').next().unwrap().to_owned()
    }

    /// The engineer aborts the merge in a terminal and edits a file: nothing tells that from
    /// what a reset leaves, so the worktree is put back, and the edit is kept under a ref.
    #[test]
    fn edits_made_by_hand_after_an_abort_are_kept_under_a_ref_before_the_worktree_is_put_back() {
        let (dir, repo, theirs) = parted("conflicts-kept");
        let root = dir.path();
        let ours = repo.head().unwrap().unwrap();

        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["merge", "--abort"]);
        fs::write(root.join("a.txt"), "mine, by hand\n").unwrap();
        fs::write(root.join("notes.txt"), "untracked\n").unwrap();

        let Standing::TakenBack {
            kept: Some(kept), ..
        } = standing(&repo, false).unwrap()
        else {
            panic!("the worktree's files are kept");
        };

        assert_eq!(repo.head().unwrap().unwrap(), ours);
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());
        assert_eq!(
            git(root, &["show", &format!("{kept}:a.txt")]),
            "mine, by hand"
        );
        assert_eq!(
            git(root, &["show", &format!("{kept}:notes.txt")]),
            "untracked"
        );

        // Brought back as the note says.
        git(root, &["checkout", &kept, "--", "a.txt"]);
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "mine, by hand\n"
        );
        git(root, &["checkout", "HEAD", "--", "a.txt"]);

        // Aborted and nothing edited: there is nothing to keep, and no ref is made.
        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["merge", "--abort"]);

        let refs = git(root, &["for-each-ref", "refs/postil/taken-back"]);

        assert!(matches!(
            standing(&repo, false).unwrap(),
            Standing::TakenBack { kept: None, .. }
        ));
        assert_eq!(git(root, &["for-each-ref", "refs/postil/taken-back"]), refs);

        // Asked to merge again over such edits, the asker is told where they are.
        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["merge", "--abort"]);
        fs::write(root.join("a.txt"), "mine again\n").unwrap();

        let mut said = None;
        prepare_saying(&repo, &theirs, "upstream", &mut said).unwrap();

        let kept = kept_in(&said.unwrap());
        assert_eq!(git(root, &["show", &format!("{kept}:a.txt")]), "mine again");

        // The merge taken back from the page keeps what was resolved so far too.
        fs::write(root.join("a.txt"), "half resolved\n").unwrap();
        assert!(take_back(&repo, true).unwrap());
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());

        let all = git(
            root,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/postil/taken-back",
            ],
        );
        assert!(
            all.lines()
                .any(|kept| git(root, &["show", &format!("{kept}:a.txt")]) == "half resolved"),
            "{all}"
        );
    }

    #[test]
    fn a_merge_is_concluded_only_once_no_path_and_no_marker_is_left() {
        let (dir, repo, theirs) = parted("conflicts-settle");
        let root = dir.path();
        let ours = repo.head().unwrap().unwrap();
        let conflicted = vec!["a.txt".to_owned(), "gone.txt".to_owned()];
        assert_eq!(
            prepare(&repo, &theirs, "upstream").unwrap(),
            Prepared::Conflicts {
                paths: conflicted.clone(),
                started: true
            }
        );
        assert!(merging_in(root));

        let left = unfinished(&repo).unwrap();
        assert!(
            left.contains("2 paths are still conflicted (a.txt, gone.txt)"),
            "{left}"
        );

        // Marked resolved with its markers still in it: a commit would put them in the branch.
        git(root, &["add", "a.txt"]);
        git(root, &["rm", "--quiet", "gone.txt"]);

        let left = unfinished(&repo).unwrap();
        assert!(
            left.contains("1 path is still conflicted (a.txt)"),
            "{left}"
        );

        // Asked again, the merge under way is gone on with, and the path named again.
        assert_eq!(
            prepare(&repo, &theirs, "upstream").unwrap(),
            Prepared::Conflicts {
                paths: vec!["a.txt".to_owned()],
                started: false
            }
        );
        assert_eq!(repo.head().unwrap().unwrap(), ours, "nothing was committed");

        // Resolved in the file: the turn's commit concludes the merge, and the note goes.
        fs::write(root.join("a.txt"), "both\n").unwrap();
        assert_eq!(unfinished(&repo), None);

        let merged = repo.commit_all("merge").unwrap();
        assert_eq!(
            git(root, &["rev-list", "--parents", "-n", "1", &merged]),
            format!("{merged} {ours} {theirs}")
        );
        assert_eq!(unfinished(&repo), None);
        assert!(!merging_in(root));
        assert_eq!(
            prepare(&repo, &theirs, "upstream").unwrap(),
            Prepared::UpToDate
        );
    }

    #[test]
    fn a_path_git_left_no_markers_in_is_the_agent_s_to_mark_with_git_add() {
        let (dir, repo, theirs) = parted("conflicts-unmarked");
        let root = dir.path();

        prepare(&repo, &theirs, "upstream").unwrap();

        // Edited without `git add`: `a.txt` had markers, so losing them resolves it;
        // `gone.txt`, deleted on one side, never had any, so nothing says it was decided.
        fs::write(root.join("a.txt"), "both\n").unwrap();

        let left = unfinished(&repo).unwrap();
        assert!(
            left.contains("1 path is still conflicted (gone.txt)"),
            "{left}"
        );
        assert_eq!(repo.unmerged_paths().unwrap(), ["gone.txt"]);

        // Kept after all, and marked so: the side that changed it wins, and nothing is left.
        git(root, &["add", "gone.txt"]);
        assert_eq!(unfinished(&repo), None);

        let merged = repo.commit_all("merge").unwrap();

        assert_eq!(
            fs::read_to_string(root.join("gone.txt")).unwrap(),
            "changed\n"
        );
        assert!(
            git(root, &["rev-list", "--parents", "-n", "1", &merged]).ends_with(&theirs),
            "a merge commit"
        );
    }

    /// What `git reset` leaves of a merge: its files as ordinary changes, the markers and
    /// the base's new file among them, which the next commit would put in the branch.
    #[test]
    fn a_merge_reset_away_is_said_and_the_worktree_is_put_back_where_it_started() {
        let (dir, repo, theirs) = parted("conflicts-reset");
        let root = dir.path();
        let ours = repo.head().unwrap().unwrap();

        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["reset", "--quiet"]);
        assert!(!repo.has_merge_head().unwrap());
        assert!(
            root.join("added.txt").exists(),
            "left untracked by the reset"
        );
        assert!(
            fs::read_to_string(root.join("a.txt"))
                .unwrap()
                .contains("<<<<<<< ")
        );

        // Still the agent's to be refused: the turn that did it is not over.
        assert!(merging_in(root));

        let left = unfinished(&repo).unwrap();
        assert!(left.contains("was taken back during the turn"), "{left}");
        assert_eq!(repo.head().unwrap().unwrap(), ours);
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());
        assert!(!root.join("added.txt").exists());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "ours\n");

        // What was there is kept, on no branch, and the failure says where.
        let kept = kept_in(&left);
        assert!(
            kept.starts_with("refs/postil/taken-back/feature/"),
            "{left}"
        );
        assert_eq!(git(root, &["show", &format!("{kept}:added.txt")]), "added");
        assert!(git(root, &["show", &format!("{kept}:a.txt")]).contains("<<<<<<< "));
        assert_eq!(git(root, &["rev-parse", &format!("{kept}^")]), ours);
        assert_eq!(git(root, &["branch", "--contains", &kept]), "");
        assert!(!merging_in(root));
        assert_eq!(unfinished(&repo), None);

        // The same found by the commit of a turn stopped by force, and by the next start.
        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["reset", "--quiet"]);
        assert_eq!(blocks_commit(&repo), None);
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());
        assert_eq!(repo.head().unwrap().unwrap(), ours);
        assert!(MergeNote::read(&repo).is_none());
    }

    /// A merge under way whose unmerged paths git cannot list blocks the commit: the paths may
    /// be marked resolved with their conflict markers in them.
    #[test]
    fn a_merge_whose_open_paths_cannot_be_read_blocks_the_commit() {
        let (dir, repo, theirs) = parted("conflicts-unread");
        let root = dir.path();
        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["add", "--all"]);
        let index = root.join(".git/index");
        let whole = fs::read(&index).unwrap();

        fs::write(&index, "no index").unwrap();
        let said = blocks_commit(&repo).expect("nothing says the paths are resolved");
        assert!(
            said.starts_with("the merge Postil started could not be checked: "),
            "{said}"
        );

        fs::write(&index, whole).unwrap();
        assert_eq!(
            blocks_commit(&repo).as_deref(),
            Some("unresolved merge conflicts in a.txt")
        );
    }

    #[test]
    fn a_merge_that_cannot_be_checked_is_kept_for_the_decision() {
        let (dir, repo, theirs) = parted("conflicts-decision-unread");
        let root = dir.path();
        let config = root.join(".git/config");
        let whole = fs::read(&config).unwrap();

        // With no merge of Postil's, git is not asked, and its failure keeps nothing.
        fs::write(&config, "no config").unwrap();
        assert!(repo.merge_head().is_err());
        assert!(!kept_for_decision(&repo), "there is no merge");

        fs::write(&config, &whole).unwrap();
        prepare(&repo, &theirs, "upstream").unwrap();
        fs::write(root.join("a.txt"), "both\n").unwrap();

        fs::write(&config, "no config").unwrap();
        assert!(kept_for_decision(&repo), "nothing says the merge is gone");

        fs::write(&config, whole).unwrap();
        assert!(kept_for_decision(&repo));
        assert_eq!(repo.merge_head().unwrap(), Some(theirs));
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "both\n");
    }

    #[test]
    fn a_merge_committed_with_its_markers_is_taken_back_and_one_without_stands() {
        let (dir, repo, theirs) = parted("conflicts-committed");
        let root = dir.path();
        let ours = repo.head().unwrap().unwrap();

        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "--message", "by the agent"]);
        assert_ne!(repo.head().unwrap().unwrap(), ours);

        let left = unfinished(&repo).unwrap();
        assert!(
            left.contains("committed during the turn with conflict markers left in a.txt"),
            "{left}"
        );
        assert_eq!(repo.head().unwrap().unwrap(), ours);
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());

        // Resolved first, the agent's own commit of the merge is the merge.
        prepare(&repo, &theirs, "upstream").unwrap();
        fs::write(root.join("a.txt"), "both\n").unwrap();
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "--message", "by the agent"]);
        assert_eq!(unfinished(&repo), None);

        let head = repo.head().unwrap().unwrap();
        assert!(repo.is_ancestor(&theirs, &head).unwrap());
        assert!(MergeNote::read(&repo).is_none());
    }

    /// Between turns, what is found is the engineer's: a commit made since the merge was
    /// aborted by hand is kept, and a merge started by hand is not taken for Postil's.
    #[test]
    fn a_note_whose_merge_is_gone_is_dropped_and_the_engineer_s_work_since_is_kept() {
        let (dir, repo, theirs) = parted("conflicts-stale");
        let root = dir.path();

        prepare(&repo, &theirs, "upstream").unwrap();
        git(root, &["merge", "--abort"]);
        fs::write(root.join("mine.txt"), "mine\n").unwrap();
        git(root, &["add", "mine.txt"]);
        git(root, &["commit", "--quiet", "--message", "by hand"]);
        let mine = repo.head().unwrap().unwrap();

        assert!(matches!(
            standing(&repo, false).unwrap(),
            Standing::TakenBack { .. }
        ));
        assert_eq!(repo.head().unwrap().unwrap(), mine);
        assert!(MergeNote::read(&repo).is_none());

        // A note left behind, then a merge by hand of another commit: not Postil's.
        prepare(&repo, &theirs, "upstream").unwrap();
        let note = fs::read(MergeNote::file(&repo)).unwrap();

        git(root, &["merge", "--abort"]);
        git(root, &["checkout", "--quiet", "-b", "other", "trunk"]);
        fs::write(root.join("a.txt"), "another\n").unwrap();
        let other = repo.commit_all("another").unwrap();

        git(root, &["checkout", "--quiet", "feature"]);
        fs::write(MergeNote::file(&repo), note).unwrap();
        git(root, &["merge", "--quiet", &other]);
        assert!(repo.has_merge_head().unwrap());
        assert!(!merging_in(root));
        assert_eq!(under_way_in(root), None);
        assert_eq!(unfinished(&repo), None);
        assert!(
            !take_back(&repo, true).unwrap(),
            "a merge by hand is left alone"
        );
        assert!(repo.has_merge_head().unwrap());

        let refused = prepare(&repo, &theirs, "upstream").unwrap_err();
        assert!(
            refused.to_string().contains("Postil did not start"),
            "{refused}"
        );
    }

    /// A file whose own content has marker lines cannot say whether it is resolved: only the
    /// agent's `git add` does, and the lines stay in the merge.
    #[test]
    fn a_file_with_marker_lines_of_its_own_is_resolved_by_git_add_alone() {
        let dir = TempDir::new("conflicts-own-markers");
        let root = dir.path();
        git(root, &["init", "--quiet", "-b", "trunk"]);
        git(root, &["config", "user.name", "Postil Test"]);
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        );

        let fixture = "<<<<<<< ours\nleft\n=======\nright\n>>>>>>> theirs\n";
        fs::write(root.join("fixture.txt"), format!("base\n{fixture}")).unwrap();
        fs::write(root.join("doc.md"), "Title\n=======\nbase\n").unwrap();

        let repo = Repo::open(root).unwrap();
        repo.commit_all("base").unwrap();
        git(root, &["checkout", "--quiet", "-b", "upstream"]);
        fs::write(root.join("fixture.txt"), format!("theirs\n{fixture}")).unwrap();
        fs::write(root.join("doc.md"), "Title\n=======\ntheirs\n").unwrap();
        let theirs = repo.commit_all("theirs").unwrap();

        git(root, &["checkout", "--quiet", "-b", "feature", "trunk"]);
        fs::write(root.join("fixture.txt"), format!("ours\n{fixture}")).unwrap();
        fs::write(root.join("doc.md"), "Title\n=======\nours\n").unwrap();
        repo.commit_all("ours").unwrap();

        prepare(&repo, &theirs, "upstream").unwrap();

        let note = MergeNote::read(&repo).unwrap();
        let noted = |path: &str| note.paths.iter().find(|noted| noted.path == path).unwrap();
        assert!(noted("fixture.txt").own);
        assert!(!noted("doc.md").own);
        assert!(noted("doc.md").bars);

        // Edited alone: the heading's underline is not a conflict's, so `doc.md` is resolved;
        // the fixture's own lines look like one, so only `git add` says it is.
        fs::write(root.join("fixture.txt"), format!("both\n{fixture}")).unwrap();
        fs::write(root.join("doc.md"), "Title\n=======\nboth\n").unwrap();

        let left = unfinished(&repo).unwrap();
        assert!(
            left.contains("1 path is still conflicted (fixture.txt)"),
            "{left}"
        );
        git(root, &["add", "fixture.txt"]);
        assert_eq!(unfinished(&repo), None);

        let merged = repo.commit_all("merge").unwrap();
        assert!(
            git(root, &["rev-list", "--parents", "-n", "1", &merged]).ends_with(&theirs),
            "a merge commit"
        );
        assert_eq!(
            fs::read_to_string(root.join("fixture.txt")).unwrap(),
            format!("both\n{fixture}")
        );
    }

    #[test]
    fn marker_lines_are_told_by_their_length_and_a_note_that_names_a_path_outside_is_not_read() {
        let sides = Markers {
            sides: true,
            bars: false,
        };
        let bars = Markers {
            sides: false,
            bars: true,
        };

        assert_eq!(Markers::in_bytes(b"a\n<<<<<<< HEAD\nb\n", 7), sides);
        assert_eq!(Markers::in_bytes(b">>>>>>> abc\r\n", 7), sides);
        assert_eq!(Markers::in_bytes(b"||||||| base\n", 7), sides);

        // The line between the sides, left behind when only the others were removed.
        assert_eq!(Markers::in_bytes(b"ours\n=======\ntheirs\n", 7), bars);
        for none in [
            &b"<<<<<<<< eight\n"[..],
            b"<<<<<<<seven and no space\n",
            b"======== eight\n========\n",
            b"======= trailing\n",
            b"text <<<<<<< HEAD\n",
        ] {
            assert_eq!(Markers::in_bytes(none, 7), Markers::default(), "{none:?}");
        }

        // As long as the path's `conflict-marker-size` says.
        assert_eq!(Markers::in_bytes(b"<<<<<<<<< HEAD\n", 9), sides);
        assert_eq!(Markers::in_bytes(b"<<<<<<< HEAD\n", 9), Markers::default());

        let (_dir, repo, theirs) = parted("conflicts-note-paths");
        prepare(&repo, &theirs, "upstream").unwrap();

        let file = MergeNote::file(&repo);
        let written = fs::read_to_string(&file).unwrap();

        assert!(MergeNote::read(&repo).is_some());
        for outside in ["../a.txt", "/etc/hosts", "sub/../../a.txt"] {
            fs::write(&file, written.replace("\"a.txt\"", &format!("{outside:?}"))).unwrap();
            assert!(MergeNote::read(&repo).is_none(), "{outside}");
        }

        fs::write(&file, written.replace(&theirs, "--upload-pack=x")).unwrap();
        assert!(MergeNote::read(&repo).is_none());
    }

    #[test]
    fn a_merge_made_by_hand_is_not_gone_on_with_and_a_clean_one_is_committed() {
        let (dir, repo, theirs) = parted("conflicts-by-hand");
        let root = dir.path();
        git(root, &["merge", "--quiet", &theirs]);
        assert!(repo.has_merge_head().unwrap());

        let refused = prepare(&repo, &theirs, "upstream").unwrap_err();
        assert!(
            refused.to_string().contains("Postil did not start"),
            "{refused}"
        );
        assert_eq!(unfinished(&repo), None, "not Postil's to check");
        repo.abort_merge().unwrap();

        // What was left in the worktree is committed first, and a merge that then applies
        // with no conflict is committed too.
        git(root, &["checkout", "--quiet", "-b", "apart", "trunk"]);
        fs::write(root.join("left.txt"), "left\n").unwrap();

        let Prepared::Merged(merged) = prepare(&repo, &theirs, "upstream").unwrap() else {
            panic!("a merge with no conflict is committed");
        };
        assert_eq!(repo.head().unwrap().unwrap(), merged);
        assert_eq!(repo.changed().unwrap(), Vec::<String>::new());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "theirs\n");

        let parents = git(root, &["rev-list", "--parents", "-n", "1", &merged]);
        assert!(parents.ends_with(&theirs), "{parents}");
    }
}
