//! On-disk persistence, cross-window ownership locks, and diff files for Lane Pipelines.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{
    AutopilotEnd, MAX_FINISHED_PIPELINES, PIPELINES_VERSION, PIPELINES_VERSIONS_READ, PipelineRun,
    PipelineStatus,
};
use crate::error::{Error, Result};
use crate::files::{
    self, Stored, load_versioned, load_versioned_migrating, save_json, write_atomically,
};
use crate::lane::WorkKind;
use crate::run::check::CheckState;
use crate::sync::lock;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PipelinesFile {
    pub(super) version: u32,
    pub(super) pipelines: Vec<PipelineRun>,
}

/// `pipelines.json` read as a `T`: of the version this build writes, or of an older one it
/// reads as it is ([`PIPELINES_VERSIONS_READ`]). [`Stored::Newer`] for a newer Postil's.
pub(in crate::run) fn load_pipelines_file<T: serde::de::DeserializeOwned>(
    file: &Path,
) -> Stored<T> {
    load_versioned_migrating(file, PIPELINES_VERSION, |version, raw| {
        PIPELINES_VERSIONS_READ
            .contains(&version)
            .then(|| serde_json::from_value(raw).ok())
            .flatten()
    })
}

/// The run ids of the pipelines file, each with its pipeline's id, as read at `stamp`
/// ([`Runner::thread_of_pipeline_run`]). `owners` is `None` for a file that is there and could
/// not be read: which runs are a pipeline's is then not known.
#[derive(Debug)]
pub(in crate::run) struct RunsOnDisk {
    pub(super) stamp: crate::repo::FileStamp,
    pub(super) owners: Option<HashMap<String, String>>,
}

/// Every run id of the pipelines in `file` (each pipeline's own, its stages', and those of
/// its history), with its pipeline's id. `None` when the file cannot be read, or a newer
/// Postil wrote it.
pub(super) fn runs_in(file: &Path) -> Option<HashMap<String, String>> {
    /// What is read of the file: each pipeline's run ids, and nothing of its task, plan or
    /// findings, which are most of the file and are not kept here.
    #[derive(Deserialize)]
    struct Ids {
        pipelines: Vec<IdsOf>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct IdsOf {
        id: String,
        history_run_ids: Vec<String>,
        stages: Vec<StageId>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StageId {
        run_id: Option<String>,
    }

    let Stored::Current(stored) = load_pipelines_file::<Ids>(file) else {
        return None;
    };

    let mut owners = HashMap::new();
    for pipeline in stored.pipelines {
        let stages = pipeline.stages.into_iter().filter_map(|stage| stage.run_id);
        for run in pipeline.history_run_ids.into_iter().chain(stages) {
            owners.entry(run).or_insert_with(|| pipeline.id.clone());
        }
        owners.entry(pipeline.id.clone()).or_insert(pipeline.id);
    }

    Some(owners)
}

/// The lock a Postil process holds for as long as its runner of the repository whose
/// pipelines are in `file` lives: `<git dir>/postil/owners/<pid>.lock`.
pub(super) fn owner_lock_file(file: &Path, pid: u32) -> PathBuf {
    file.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("owners")
        .join(format!("{pid}.lock"))
}

/// How many times [`hold_owner_lock`] asks for the lock, and how long it waits between asks
/// found held: another window's probe ([`other_owner_alive`]) holds it only as it looks.
const OWNER_LOCK_TRIES: usize = 10;
#[cfg(test)]
pub(super) const OWNER_LOCK_RETRY: Duration = Duration::from_millis(5);
#[cfg(not(test))]
const OWNER_LOCK_RETRY: Duration = Duration::from_millis(5);

/// Why [`hold_owner_lock`] could not take the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::run) enum OwnerLockFailure {
    /// Held all the while it was asked for: another window's probe, or something else.
    Busy,
    /// Not to be had here: the file system locks no files.
    Unavailable,
    /// Its folder or file could not be made or opened, for now (too many files open, a full
    /// disk, a folder another user made): the lock may be had later, so nothing goes on
    /// without it.
    Io,
}

/// Whether `path` still names `file`, opened there before; `None` when either cannot be read.
fn names(path: &Path, file: &fs::File) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;

    let opened = file.metadata().ok()?;
    let named = fs::metadata(path).ok()?;

    Some((opened.dev(), opened.ino()) == (named.dev(), named.ino()))
}

/// This process's owner lock for the pipelines in `file` ([`owner_lock_file`]), held until it
/// is dropped, which removes it. Without it, a pipeline this process ran would read as
/// interrupted to other windows, which could resume or stop it under it ([`Runner::claim_owner`]).
pub(in crate::run) fn hold_owner_lock(
    file: &Path,
) -> std::result::Result<OwnerLock, OwnerLockFailure> {
    let path = owner_lock_file(file, std::process::id());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| OwnerLockFailure::Io)?;
    }

    // Another window that finds the file unlocked takes its owner for gone and removes it
    // ([`other_owner_alive`]): between this open and the lock, it may remove the very file
    // opened here, and a lock on a file no longer at `path` would read as no owner at all. So
    // the lock counts only once `path` still names the file it is on; else it is taken again.
    // That probe also holds the lock for a moment as it looks: found held, it is asked for
    // again shortly, as the probe lets it go at once.
    for _ in 0..OWNER_LOCK_TRIES {
        let held = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|_| OwnerLockFailure::Io)?;
        match held.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(OWNER_LOCK_RETRY);
                continue;
            }
            Err(fs::TryLockError::Error(_)) => {
                // Unlocked, the file would only say an owner is gone.
                drop(fs::remove_file(&path));

                return Err(OwnerLockFailure::Unavailable);
            }
        }

        if names(&path, &held) == Some(true) {
            return Ok(OwnerLock { path, _held: held });
        }
    }

    Err(OwnerLockFailure::Busy)
}

/// This process's owner lock for the pipelines in `file`, shared by every runner of this
/// process on that repository: a lock is held per open file, so a second runner taking its own
/// would find the first's in the way (a runner closed but not yet dropped, say) and fail. The
/// lock goes, and its file with it, once the last runner holding it is dropped.
pub(in crate::run) fn shared_owner_lock(
    file: &Path,
) -> std::result::Result<Arc<OwnerLock>, OwnerLockFailure> {
    static HELD: Mutex<Vec<(PathBuf, std::sync::Weak<OwnerLock>)>> = Mutex::new(Vec::new());

    let path = owner_lock_file(file, std::process::id());
    let mut held = lock(&HELD);
    // One pass finds this repository's lock and forgets the ones every runner let go of.
    let mut found = None;
    held.retain(|(at, weak)| {
        let Some(live) = weak.upgrade() else {
            return false;
        };
        if *at == path {
            found = Some(live);
        }
        true
    });
    if let Some(found) = found {
        return Ok(found);
    }

    let shared = Arc::new(hold_owner_lock(file)?);
    held.push((path, Arc::downgrade(&shared)));

    Ok(shared)
}

/// A held owner lock ([`hold_owner_lock`]).
#[derive(Debug)]
pub(crate) struct OwnerLock {
    path: PathBuf,
    _held: fs::File,
}

impl Drop for OwnerLock {
    fn drop(&mut self) {
        // Removed before the lock goes with the file: an owner whose file is gone reads as
        // gone, as it is.
        drop(fs::remove_file(&self.path));
    }
}

/// Whether the Postil process `pid`, another than this one, still owns pipelines in `file`:
/// whether it holds its owner lock. Unlike asking whether some process has that pid, this
/// cannot be fooled by the pid's reuse after a crash or a restart. A lock found free is a
/// crashed owner's, and its file is removed.
pub(super) fn other_owner_alive(file: &Path, pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }

    let path = owner_lock_file(file, pid);
    // A file found unlocked may be one its owner let go of and removed after it was opened
    // here, with a new one made at `path` since (the owner's next runner): only a file `path`
    // still names says the owner is gone, and is removed; another is looked at in its place.
    for _ in 0..OWNER_LOCK_TRIES {
        let Ok(found) = fs::File::options().write(true).open(&path) else {
            return false;
        };
        match found.try_lock() {
            Err(fs::TryLockError::WouldBlock) => return true,
            Err(fs::TryLockError::Error(_)) => return false,
            Ok(()) => {}
        }

        match names(&path, &found) {
            // Nothing at `path` now: no owner holds it.
            None => return false,
            Some(true) => {
                drop(fs::remove_file(&path));

                return false;
            }
            Some(false) => {}
        }
    }

    // A new file each time it was looked at: an owner making them is alive.
    true
}

/// The version of [`ReviewedHeadsFile`].
const REVIEWED_HEADS_VERSION: u32 = 1;

/// How many reviewed commits [`ReviewedHeadsFile`] keeps, the oldest dropped first.
const MAX_REVIEWED_HEADS: usize = 500;

/// `reviewed-heads.json`, beside `pipelines.json`: the commits of pull requests a read-only
/// review completed at, once its pipeline left the list (cleared or pruned), so that
/// Autopilot does not review the same commit again ([`super::Runner::reviewed_at_head`]). A
/// review that failed or was stopped reviewed nothing, and is not kept.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedHeadsFile {
    version: u32,
    heads: Vec<ReviewedHead>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedHead {
    number: u64,
    head: String,
}

fn reviewed_heads_file(file: &Path) -> PathBuf {
    file.with_file_name("reviewed-heads.json")
}

/// The commit pipeline `p` completed a read-only review of a pull request at, if it did.
fn reviewed_head(p: &PipelineRun) -> Option<ReviewedHead> {
    if !p.is_review() || p.status != PipelineStatus::Completed {
        return None;
    }

    Some(ReviewedHead {
        number: p.number,
        head: p.head_oid.clone()?,
    })
}

/// Keeps the commits that `gone`, pipelines leaving `file`, completed reviews at. Called under
/// the pipelines lock, which keeps two saves from losing each other's.
pub(super) fn remember_reviewed_heads(file: &Path, gone: &[&PipelineRun]) {
    let reviewed: Vec<ReviewedHead> = gone.iter().filter_map(|p| reviewed_head(p)).collect();
    if reviewed.is_empty() {
        return;
    }

    let heads_file = reviewed_heads_file(file);
    let mut stored = match load_versioned::<ReviewedHeadsFile>(&heads_file, REVIEWED_HEADS_VERSION)
    {
        Stored::Current(stored) => stored,
        Stored::Nothing => ReviewedHeadsFile::default(),
        Stored::Newer => return,
    };
    for head in reviewed {
        if !stored.heads.contains(&head) {
            stored.heads.push(head);
        }
    }

    let over = stored.heads.len().saturating_sub(MAX_REVIEWED_HEADS);
    stored.heads.drain(..over);
    stored.version = REVIEWED_HEADS_VERSION;
    drop(save_json(&heads_file, &stored));
}

/// Whether a review that left `file` completed at commit `head` of pull request `number`
/// ([`remember_reviewed_heads`]).
pub(super) fn reviewed_head_in(file: &Path, number: u64, head: &str) -> bool {
    match load_versioned::<ReviewedHeadsFile>(&reviewed_heads_file(file), REVIEWED_HEADS_VERSION) {
        Stored::Current(stored) => stored
            .heads
            .iter()
            .any(|kept| kept.number == number && kept.head == head),
        Stored::Nothing | Stored::Newer => false,
    }
}

/// Advisory lock path alongside `<git dir>/postil/pipelines.json`.
pub(super) fn pipelines_lock_file(file: &Path) -> PathBuf {
    file.with_extension("lock")
}

/// Externalized PR diff path `<git dir>/postil/pipelines/<id>.diff` so large diffs do not bloat
/// `pipelines.json`.
pub(super) fn pipeline_diff_file(file: &Path, id: &str) -> PathBuf {
    file.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("pipelines")
        .join(format!("{id}.diff"))
}

/// Removes externalized `.diff` files for `ids`, returning total bytes reclaimed.
pub(super) fn remove_pipeline_diffs(file: &Path, ids: &[&str]) -> u64 {
    let mut freed = 0u64;
    for id in ids {
        let diff_path = pipeline_diff_file(file, id);
        let bytes = fs::metadata(&diff_path).map_or(0, |m| m.len());
        if fs::remove_file(&diff_path).is_ok() {
            freed = freed.saturating_add(bytes);
        }
    }
    freed
}

/// The diff of `p`, a PR review: the one it holds, made in this process, else the one saved
/// beside `file`, read when asked for rather than at load, as a long history of reviews would
/// otherwise be held whole for every project open. `None` for an issue, or a diff not read.
pub(super) fn pr_diff_of(file: &Path, p: &PipelineRun) -> Option<Arc<str>> {
    if p.kind != WorkKind::PullRequest {
        return None;
    }

    p.pr_diff.clone().or_else(|| saved_diff(file, &p.id))
}

/// The diff saved beside `file` for pipeline `id`, if it can be read.
pub(super) fn saved_diff(file: &Path, id: &str) -> Option<Arc<str>> {
    fs::read_to_string(pipeline_diff_file(file, id))
        .ok()
        .map(Arc::from)
}

/// Marks a persisted `AwaitingGate` pipeline as `Stopped` on disk for a non-open monitored repo.
/// Its thread is left: discarding it needs the project's runner, so it is discarded from that
/// project, like any other thread.
///
/// # Errors
///
/// [`Error::NoSuchPipeline`] when the file has no such pipeline, and
/// [`Error::PipelineConflict`] when it is not awaiting plan approval, another live Postil
/// process owns it (that process would put the gate back on its next save), or the file is a
/// newer Postil's.
pub(crate) fn discard_persisted_gate(file: &Path, pipeline_id: &str) -> Result<()> {
    let _guard = files::lock(&pipelines_lock_file(file)).map_err(|_| {
        Error::PipelineConflict(format!(
            "the pipelines file is busy: try discarding pipeline {pipeline_id} again"
        ))
    })?;

    let mut map = match load_pipelines_file::<PipelinesFile>(file) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                p.seen = Some(fingerprint(&p));
                (p.id.clone(), p)
            })
            .collect::<HashMap<_, _>>(),
        // Not written over, as no save writes over it: the newer Postil's to change.
        Stored::Newer => {
            return Err(Error::PipelineConflict(format!(
                "the pipelines of this repository were saved by a newer Postil: discard \
                 pipeline {pipeline_id} there"
            )));
        }
        Stored::Nothing => HashMap::new(),
    };
    let Some(pipeline) = map.get_mut(pipeline_id) else {
        return Err(Error::NoSuchPipeline {
            id: pipeline_id.to_owned(),
        });
    };
    if pipeline.status != PipelineStatus::AwaitingGate {
        return Err(Error::PipelineConflict(format!(
            "pipeline {pipeline_id} is not awaiting plan approval"
        )));
    }

    // Another live Postil process holds this gate in memory, and its next save would put the
    // gate back: the discard is its to make.
    if pipeline.owned_elsewhere(file) {
        return Err(Error::PipelineConflict(format!(
            "pipeline {pipeline_id} is open in another Postil window: discard it there"
        )));
    }

    pipeline.status = PipelineStatus::Stopped;

    // Kept for a planner that plans again, and none will.
    pipeline.revised_plan = None;
    if !save_pipelines_unlocked(file, &mut map) {
        return Err(Error::PipelineConflict(format!(
            "could not save pipelines.json while discarding {pipeline_id}"
        )));
    }

    Ok(())
}

/// Reads persisted pipelines without loading externalized `.diff` files.
pub(crate) fn read_pipelines_summary(file: &Path) -> Vec<PipelineRun> {
    if !file.exists() {
        return Vec::new();
    }
    match load_pipelines_file::<PipelinesFile>(file) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                mark_interrupted(file, &mut p);
                p
            })
            .collect(),
        Stored::Newer | Stored::Nothing => Vec::new(),
    }
}

impl PipelineRun {
    /// Whether another live Postil process owns it, by the owner locks beside `file`
    /// ([`other_owner_alive`]).
    pub(super) fn owned_elsewhere(&self, file: &Path) -> bool {
        self.owner_pid
            .is_some_and(|pid| other_owner_alive(file, pid))
    }
}

/// Marks what Postil closed on in `p`, read from `file`: its run ([`stop_if_interrupted`]) and
/// Autopilot's step for it ([`end_if_interrupted`]), and the engineer's check of its work, which
/// ended with Postil. Returns whether any was marked.
pub(super) fn mark_interrupted(file: &Path, p: &mut PipelineRun) -> bool {
    let stopped = stop_if_interrupted(file, p);
    let ended = end_if_interrupted(file, p);

    let unchecked = p
        .own_check
        .as_ref()
        .is_some_and(|check| check.state == CheckState::UnderWay)
        && !p.owned_elsewhere(file);
    if unchecked && let Some(check) = &mut p.own_check {
        check.state = CheckState::Stopped;
    }

    stopped || ended || unchecked
}

/// Marks `p`, read from `file`, stopped when it is running and no live Postil process owns it:
/// Postil exited or crashed while it ran, and it must not stay running for good. Returns
/// whether it was marked.
fn stop_if_interrupted(file: &Path, p: &mut PipelineRun) -> bool {
    if p.status != PipelineStatus::Running || p.owned_elsewhere(file) {
        return false;
    }
    p.stop("interrupted when Postil closed");
    true
}

/// What a pipeline says of a step of Autopilot's that Postil closed on.
const STEP_INTERRUPTED: &str = "Postil closed before it was done: look at the pull request on \
     GitHub before you open or push it yourself";

/// Marks the step Autopilot was taking for `p`, read from `file`, as failed when no live
/// Postil process owns the pipeline: Postil exited while it pushed or asked `gh`, and nobody
/// knows how far it came. It is not taken again. Returns whether it was marked.
fn end_if_interrupted(file: &Path, p: &mut PipelineRun) -> bool {
    if !p.step_under_way() || p.owned_elsewhere(file) {
        return false;
    }
    p.autopilot_end = Some(AutopilotEnd::Failed {
        why: STEP_INTERRUPTED.to_owned(),
    });
    true
}

/// Whether the step Autopilot was taking for `p` was marked failed as one Postil closed on
/// ([`end_if_interrupted`]).
pub(in crate::run) fn step_interrupted(p: &PipelineRun) -> bool {
    matches!(&p.autopilot_end, Some(AutopilotEnd::Failed { why }) if why == STEP_INTERRUPTED)
}

/// Loads persisted pipelines from `<git dir>/postil/pipelines.json`.
/// Any pipeline that was still `Running` when Postil exited or crashed is marked `Stopped` so it
/// is never stranded permanently in `Running`, while a pipeline actively owned by another live
/// Postil process is left untouched.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "test helper; Runner uses load_pipelines_with_stamp"
    )
)]
pub(in crate::run) fn load_pipelines(file: &Path) -> HashMap<String, PipelineRun> {
    load_pipelines_with_stamp(file).0
}

/// Like [`load_pipelines`], also returning the `FileStamp` captured inside `pipelines.lock` when
/// the file was `Stored::Current` (returning `None` on `Stored::Newer`, `Stored::Nothing`, or
/// lock contention so the next save always runs `theirs_on_disk`).
pub(in crate::run) fn load_pipelines_with_stamp(
    file: &Path,
) -> (HashMap<String, PipelineRun>, Option<crate::repo::FileStamp>) {
    if !file.exists() {
        return (HashMap::new(), None);
    }
    let guard = files::lock(&pipelines_lock_file(file)).ok();
    match load_pipelines_file::<PipelinesFile>(file) {
        Stored::Current(stored) => {
            let mut changed = false;
            let mut map = HashMap::with_capacity(stored.pipelines.len());
            for mut p in stored.pipelines {
                p.seen = Some(fingerprint(&p));
                changed |= mark_interrupted(file, &mut p);
                map.insert(p.id.clone(), p);
            }

            if changed {
                save_pipelines_unlocked(file, &mut map);
            }

            let stamp = guard
                .as_ref()
                .and_then(|_| crate::repo::FileStamp::at(file));
            (map, stamp)
        }
        Stored::Newer | Stored::Nothing => (HashMap::new(), None),
    }
}

/// Saves `map` to `file`, under its lock ([`save_pipelines_dropping`]); whether it was saved.
/// A lock not had within [`files::LOCK_WAIT`] (another process stuck holding it) or not to be
/// made saves without it: the write is still atomic and still merges the file's copy, and a
/// save skipped instead would leave every later one waiting on that holder too.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "test helper; Runner uses save_pipelines_stamped")
)]
pub(super) fn save_pipelines(file: &Path, map: &mut HashMap<String, PipelineRun>) -> bool {
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    save_pipelines_unlocked(file, map)
}

/// Saves `map` to `file` under its lock, skipping the on-disk reread & 200-pipeline fingerprint
/// pass when `file`'s [`crate::repo::FileStamp`] still matches `last_stamp`.
pub(super) fn save_pipelines_stamped(
    file: &Path,
    map: &mut HashMap<String, PipelineRun>,
    last_stamp: &mut Option<crate::repo::FileStamp>,
) -> bool {
    let guard = files::lock(&pipelines_lock_file(file)).ok();

    save_pipelines_dropping_stamped(file, map, &[], last_stamp, guard.is_some())
}

/// Like [`save_pipelines_dropping`], skipping `theirs_on_disk` when `locked` is true and
/// `last_stamp` matches disk.
pub(super) fn save_pipelines_dropping_stamped(
    file: &Path,
    map: &mut HashMap<String, PipelineRun>,
    dropped: &[&str],
    last_stamp: &mut Option<crate::repo::FileStamp>,
    locked: bool,
) -> bool {
    save_pipelines_dropping_with_stamp(file, map, dropped, Some(last_stamp), locked)
}

/// The pipelines in `file` that a save of `map` must keep as the file has them, so that each
/// process's save neither drops nor rolls back another's pipelines. Read under the pipelines
/// lock, as the save is.
///
/// - One `map` does not hold: started since this map was loaded, by another Postil process or
///   by another runner of this one (a runner closing as a new one opens the repository). Not
///   one of `dropped`, which the save removes (a start that failed): putting it back would
///   leave a pipeline that never ran.
/// - One another process owns, when that process is alive: it changes them, so its copy is
///   newer than `map`'s.
/// - One this process does not own whose file copy changed since this process last read or
///   wrote it ([`PipelineRun::seen`]): another process moved it on (finished it, retried it,
///   sent its review, say), and this process's copy is older. One whose file copy is as this
///   process last saw it is kept as `map` has it (a stop, a discard, a review sent, or
///   marking it interrupted at the load), unless its owner still runs.
///
/// The save then takes the file's copies into `map` as well.
/// Returns the on-disk pipelines that should override `map`'s copies, along with their
/// fingerprints, or `None` when the file belongs to a newer Postil version (so the caller must
/// not overwrite it). Reads `pipelines.json` once.
fn theirs_on_disk(
    file: &Path,
    map: &HashMap<String, PipelineRun>,
    dropped: &[&str],
) -> Option<Vec<(PipelineRun, u64)>> {
    let stored = match load_pipelines_file::<PipelinesFile>(file) {
        Stored::Current(stored) => stored,
        Stored::Nothing => return Some(Vec::new()),
        Stored::Newer => return None,
    };

    let ours = std::process::id();
    let keep = stored
        .pipelines
        .into_iter()
        .filter_map(|theirs| {
            let mine = map.get(&theirs.id);
            let passed_over = match mine {
                None => {
                    dropped.contains(&theirs.id.as_str())
                        && (theirs.owner_pid == Some(ours)
                            || (!theirs.status.is_active() && !theirs.owned_elsewhere(file)))
                }
                Some(mine) => mine.owner_pid == Some(ours),
            };
            if passed_over {
                return None;
            }

            let print = fingerprint(&theirs);
            let kept =
                mine.is_none_or(|mine| mine.seen != Some(print) || theirs.owned_elsewhere(file));

            kept.then_some((theirs, print))
        })
        .collect();

    Some(keep)
}

/// Zero-allocation `io::Write` sink that feeds bytes straight into a `Hasher`.
struct HashWriter<'a, H>(&'a mut H);

impl<H: std::hash::Hasher> std::io::Write for HashWriter<'_, H> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A hash of `pipeline` as the file stores it, to tell whether the file's copy changed since
/// this process read or wrote it ([`PipelineRun::seen`]). Within one process only.
pub(super) fn fingerprint(pipeline: &PipelineRun) -> u64 {
    use std::hash::Hasher;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    drop(serde_json::to_writer(HashWriter(&mut hasher), pipeline));

    hasher.finish()
}

pub(super) fn save_pipelines_unlocked(file: &Path, map: &mut HashMap<String, PipelineRun>) -> bool {
    save_pipelines_dropping(file, map, &[])
}

/// Saves `map`, as [`save_pipelines_unlocked`], and removes `dropped` from the file: pipelines
/// the caller took out of `map`, which the file would otherwise keep as another runner's.
/// Whether the file was written: not when a newer Postil's is there, nor when writing failed.
pub(super) fn save_pipelines_dropping(
    file: &Path,
    map: &mut HashMap<String, PipelineRun>,
    dropped: &[&str],
) -> bool {
    save_pipelines_dropping_with_stamp(file, map, dropped, None, false)
}

fn save_pipelines_dropping_with_stamp(
    file: &Path,
    map: &mut HashMap<String, PipelineRun>,
    dropped: &[&str],
    last_stamp: Option<&mut Option<crate::repo::FileStamp>>,
    locked: bool,
) -> bool {
    /// [`PipelinesFile`] as written: the pipelines by reference, so a save copies none of them.
    #[derive(Serialize)]
    struct Written<'a> {
        version: u32,
        pipelines: Vec<&'a PipelineRun>,
    }

    let my_pid = std::process::id();
    let has_foreign_owner = map
        .values()
        .any(|p| p.owner_pid.is_some_and(|pid| pid != 0 && pid != my_pid));
    let unchanged = locked
        && !has_foreign_owner
        && last_stamp
            .as_deref()
            .and_then(|stamp| stamp.as_ref())
            .is_some_and(|seen| crate::repo::FileStamp::at(file).as_ref() == Some(seen));
    let on_disk = if unchanged {
        Vec::new()
    } else {
        let Some(on_disk) = theirs_on_disk(file, map, dropped) else {
            return false;
        };
        on_disk
    };
    let on_disk_ids: HashSet<&str> = on_disk.iter().map(|(p, _)| p.id.as_str()).collect();
    let mut pipelines: Vec<&PipelineRun> = map
        .values()
        .filter(|p| !on_disk_ids.contains(p.id.as_str()))
        .chain(on_disk.iter().map(|(p, _)| p))
        .collect();
    pipelines.sort_by(|a, b| newest_first(a, b));

    // Newest first: every active pipeline is kept, and the newest finished ones up to the cap.
    // So is each pull request's newest review not yet posted, beside the cap: pruned, its
    // findings would go unread, with no word. An older one of the same pull request is
    // superseded by it, and Autopilot reviews each push, so it counts as any other.
    let mut finished = 0usize;
    let mut pruned: Vec<&PipelineRun> = Vec::new();
    let mut unposted_reviews: HashSet<u64> = HashSet::new();
    let mut pending_decisions: HashSet<(WorkKind, u64)> = HashSet::new();
    pipelines.retain(|p| {
        if p.status.is_active() {
            return true;
        }

        if p.has_unposted_review() && unposted_reviews.insert(p.number) {
            return true;
        }

        if p.status == PipelineStatus::NeedsDecision && pending_decisions.insert(p.item()) {
            return true;
        }

        finished += 1;
        let kept = finished <= MAX_FINISHED_PIPELINES;
        if !kept {
            pruned.push(*p);
        }

        kept
    });

    // Only the pipelines kept get a diff file: one pruned here would be written to be removed.
    write_missing_pr_diffs(file, &pipelines);

    let has_external_on_disk = on_disk.iter().any(|(p, _)| !map.contains_key(&p.id));
    let stored = Written {
        version: PIPELINES_VERSION,
        pipelines,
    };
    let saved = save_json(file, &stored).is_ok();
    if saved {
        remember_reviewed_heads(file, &pruned);
        let pruned: Vec<String> = pruned.iter().map(|p| p.id.clone()).collect();
        if let Some(stamp_slot) = last_stamp {
            // Only cache a stamp when we held `pipelines.lock` and every written pipeline lives
            // in `map`: if disk holds another window's or sibling runner's pipelines outside
            // `map`, a later stamped fast-path save would skip `theirs_on_disk` and erase them.
            *stamp_slot = if locked && !has_external_on_disk {
                crate::repo::FileStamp::at(file)
            } else {
                None
            };
        }

        // Gone from memory as from the file, diff and all: a long day of reviews must not keep
        // every one, nor write it again at each save.
        for id in &pruned {
            drop(fs::remove_file(pipeline_diff_file(file, id)));
            map.remove(id);
        }

        // In the file now, as `map` holds them: a later change made elsewhere is newer.
        for pipeline in map.values_mut() {
            if !on_disk_ids.contains(pipeline.id.as_str()) {
                pipeline.seen = Some(fingerprint(pipeline));
            }
        }
    } else if !locked && let Some(stamp_slot) = last_stamp {
        *stamp_slot = None;
    }

    // The file's copy, preferred to `map`'s, is the one to go by here too: a pipeline another
    // window finished must not stay running in this one's checks until it reopens. The diff
    // is not in the file, and is the same for both.
    for (mut theirs, print) in on_disk {
        if let Some(mine) = map.get_mut(&theirs.id) {
            let diff = mine.pr_diff.take();

            theirs.seen = Some(print);
            *mine = theirs;
            if mine.pr_diff.is_none() {
                mine.pr_diff = diff;
            }
        }
    }

    saved
}

/// The order pipelines are listed and kept in: the newest first.
pub(super) fn newest_first(a: &PipelineRun, b: &PipelineRun) -> std::cmp::Ordering {
    b.created_at
        .cmp(&a.created_at)
        .then_with(|| b.id.cmp(&a.id))
}

/// Writes any in-memory PR diff that has not yet been flushed to its sibling `.diff` file.
fn write_missing_pr_diffs(file: &Path, pipelines: &[&PipelineRun]) {
    for p in pipelines {
        if let Some(diff) = &p.pr_diff {
            let diff_path = pipeline_diff_file(file, &p.id);
            if !diff_path.exists() {
                drop(write_atomically(&diff_path, diff.as_bytes()));
            }
        }
    }
}
