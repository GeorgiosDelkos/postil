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
use crate::settings::Settings;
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

/// The merge Postil started in a worktree and has not seen concluded.
#[derive(Debug, Serialize, Deserialize)]
struct MergeNote {
    /// The commit being merged in.
    base: String,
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
}

impl MergeNote {
    fn file(tree: &Repo) -> PathBuf {
        tree.postil_dir().join(NOTE_FILE)
    }

    /// The note of `tree`'s worktree; `None` with none, or one that cannot be read.
    fn read(tree: &Repo) -> Option<Self> {
        serde_json::from_slice(&fs::read(Self::file(tree)).ok()?).ok()
    }

    fn write(&self, tree: &Repo) -> Result<()> {
        let file = Self::file(tree);
        let written = fs::create_dir_all(tree.postil_dir()).and_then(|()| {
            fs::write(
                &file,
                serde_json::to_vec(self).expect("a merge note is plain JSON"),
            )
        });
        written.map_err(|source| Error::WriteWorktree { path: file, source })
    }

    fn forget(tree: &Repo) {
        fs::remove_file(Self::file(tree)).ok();
    }

    /// The paths still to resolve: those unmerged in the index, and those whose file still
    /// holds conflict markers though the index says resolved (`git add` of a file not
    /// edited), which a commit would put in the branch.
    fn open_paths(&self, tree: &Repo) -> Result<Vec<String>> {
        let mut open = tree.unmerged_paths()?;
        open.extend(
            self.paths
                .iter()
                .filter(|noted| has_markers(tree.root(), &noted.path))
                .map(|noted| noted.path.clone()),
        );
        open.sort_unstable();
        open.dedup();
        Ok(open)
    }
}

/// Whether the file at `path` under `root` holds a conflict marker git wrote: a line that
/// starts with seven `<` or `>` and a space. The `=======` between the sides is not looked
/// for: a heading's underline reads the same. A folder, a link or a missing file holds none.
fn has_markers(root: &Path, path: &str) -> bool {
    let file = root.join(path);
    if !fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    fs::read(&file).is_ok_and(|bytes| {
        bytes
            .split(|&byte| byte == b'\n')
            .any(|line| line.starts_with(b"<<<<<<< ") || line.starts_with(b">>>>>>> "))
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
fn prepare(tree: &Repo, base: &str, label: &str) -> Result<Prepared> {
    let message = merge_message(label, base);
    let mut concluded = false;
    if tree.has_merge_head()? {
        let Some(note) = MergeNote::read(tree) else {
            return Err(Error::BadRequest(
                "the worktree has an unfinished merge Postil did not start: commit or abort \
                 it there (`git merge --abort`), then resolve the conflicts again"
                    .to_owned(),
            ));
        };
        let open = note.open_paths(tree)?;
        if !open.is_empty() {
            return Ok(Prepared::Conflicts {
                paths: open,
                started: false,
            });
        }
        tree.commit_all(&merge_message(label, &note.base))?;
        concluded = true;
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
    match tree.merge_no_commit(base)? {
        MergeStart::UpToDate => Ok(Prepared::UpToDate),
        MergeStart::Clean => Ok(Prepared::Merged(tree.commit_all(&message)?)),
        MergeStart::Conflicts(paths) => {
            let note = MergeNote {
                base: base.to_owned(),
                paths: paths
                    .iter()
                    .map(|path| NotedPath {
                        path: path.clone(),
                        marked: has_markers(tree.root(), path),
                    })
                    .collect(),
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
/// still to resolve: `HEAD`, since nothing can be committed until they are. `None` when the
/// worktree is to be committed as any other, a note whose merge is gone dropped first.
///
/// # Errors
///
/// [`Error::BadRequest`] for a run that only reads: its edits are undone by going back to
/// the commit it started from, which would take the merge with them.
pub(super) fn waits_at(tree: &Repo, header: &Header) -> Result<Option<String>> {
    let Some(note) = MergeNote::read(tree) else {
        return Ok(None);
    };
    if !tree.has_merge_head()? {
        MergeNote::forget(tree);
        return Ok(None);
    }
    let open = note.open_paths(tree)?;
    if open.is_empty() {
        return Ok(None);
    }
    let reads = header.read_only
        || header.remember.is_some()
        || header.review.as_ref().is_some_and(|stage| !stage.judges());
    if reads {
        return Err(Error::BadRequest(format!(
            "a merge of the base branch is under way in the thread's worktree, with \
             conflicts left in {}: resolve them first",
            named(&open)
        )));
    }
    tree.head()?.ok_or(Error::NoCommit).map(Some)
}

/// Why the merge Postil started in `tree` cannot be committed as a turn that ended well ends
/// there, or `None` when the turn's commit is to go on: with no merge of Postil's, or with
/// every path resolved. A path whose markers the agent removed without `git add` is marked
/// resolved here, so only what is still conflicted stands in the way. Nothing is committed
/// or taken back: the merge stays under way for the next turn to go on with.
pub(super) fn unfinished(tree: &Repo) -> Option<String> {
    let note = MergeNote::read(tree)?;
    let unread = |error: &Error| {
        Some(format!(
            "the merge Postil started could not be checked: {}",
            error_chain(error)
        ))
    };
    match tree.has_merge_head() {
        Ok(true) => {}
        Ok(false) => {
            MergeNote::forget(tree);
            // Committed by the agent, though it was told not to: the merge is in the branch.
            let merged = tree
                .head()
                .ok()
                .flatten()
                .is_some_and(|head| tree.is_ancestor(&note.base, &head).unwrap_or(false));
            return (!merged).then(|| {
                format!(
                    "the merge of {} that Postil started is no longer under way in the \
                     worktree: it was taken back, so the conflicts are not resolved. Resolve \
                     the conflicts again to start it over",
                    note.base
                )
            });
        }
        Err(error) => return unread(&error),
    }
    let unmerged = match tree.unmerged_paths() {
        Ok(unmerged) => unmerged,
        Err(error) => return unread(&error),
    };
    let resolved: Vec<String> = unmerged
        .into_iter()
        .filter(|path| {
            note.paths
                .iter()
                .any(|noted| noted.marked && noted.path == *path)
                && fs::symlink_metadata(tree.root().join(path)).is_ok_and(|meta| meta.is_file())
                && !has_markers(tree.root(), path)
        })
        .collect();
    if let Err(error) = tree.stage(&resolved) {
        return unread(&error);
    }
    let open = match note.open_paths(tree) {
        Ok(open) => open,
        Err(error) => return unread(&error),
    };
    if open.is_empty() {
        return None;
    }
    let (count, verb) = if open.len() == 1 {
        ("1 path".to_owned(), "is")
    } else {
        (format!("{} paths", open.len()), "are")
    };
    Some(format!(
        "the merge is not finished: {count} {verb} still conflicted ({}). Nothing was \
         committed, and the merge is left under way in the worktree: resolve the conflicts \
         again, or follow up, to go on with it",
        named(&open)
    ))
}

/// Why a commit of everything in `tree` must not be made now: a merge Postil started waits
/// there with paths still to resolve, one of them marked resolved with its conflict markers
/// in it perhaps, which the commit would put in the branch. A turn that ends well is checked
/// before its commit ([`unfinished`]); this keeps the commit of one stopped by force out too.
pub(super) fn blocks_commit(tree: &Repo) -> Option<String> {
    let note = MergeNote::read(tree)?;
    if !tree.has_merge_head().unwrap_or(false) {
        return None;
    }
    let open = note.open_paths(tree).ok()?;
    (!open.is_empty()).then(|| format!("unresolved merge conflicts in {}", named(&open)))
}

/// Whether a merge Postil started is under way in the worktree at `path`: its agent is then
/// refused `git merge`, as a pipeline's is, since an abort or a commit of its own would take
/// the merge out of Postil's hands.
pub(super) fn merging_in(path: &Path) -> bool {
    Repo::open(path).is_ok_and(|tree| MergeNote::file(&tree).is_file())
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
     Do not run `git merge`, `git rebase`, `git commit`, `git reset` or `git stash`: Postil \
     started the merge, and commits it when your turn ends, once no path is left conflicted.";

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
         decides. Summarize how you resolved each path.",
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
        Prepared::UpToDate => "\n\nThis branch has the base branch's commit already: there \
             was nothing to merge, and no path is conflicted. Run the project's relevant \
             checks and tests, and say so.\n"
            .to_owned(),
    }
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
        if let Some(thread) = self.writable_thread_of(request.number)? {
            let latest_run = self.latest_turn(&thread.id)?;
            self.resolve_pull_request_conflicts(&thread.id, &latest_run, settings)?;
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
        self.start_pipeline(request, settings)
            .map(|pipeline| ConflictRun::Pipeline(Box::new(pipeline)))
    }

    /// The open thread whose pull request is number `number` and whose runs may change files:
    /// the one a conflict follow-up goes to. The one that ran last when there are several.
    fn writable_thread_of(&self, number: u64) -> Result<Option<Thread>> {
        Ok(thread::all(&self.repo)?
            .into_iter()
            .filter(|thread| {
                thread.mode == Mode::Work
                    && matches!(thread.state, State::Open | State::Evicted)
                    && thread.pull_request.as_ref().is_some_and(|pull| {
                        matches!(pull.state, PullState::Open)
                            && github::pr_number_from_url(&pull.url) == Some(number)
                    })
            })
            .max_by_key(|thread| thread.last_run))
    }

    /// The latest turn of thread `thread_id`, which a follow-up follows: its newest run that
    /// is a turn of it, a pipeline's stage or a follow-up, and no review or draft beside it.
    fn latest_turn(&self, thread_id: &str) -> Result<String> {
        for id in self.ids()? {
            let Ok(header) = self.header_by_id(&id) else {
                continue;
            };
            if header.review.is_some()
                || header.analysis.is_some()
                || header.remember.is_some()
                || header.plan.is_some()
            {
                continue;
            }
            if self.root_run_id(&id).ok().as_deref() == Some(thread_id) {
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
    /// repository has none: the base is then the local branch.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when neither names a branch; the git errors.
    pub(super) fn pull_base(&self, thread: &Thread) -> Result<(Option<String>, String)> {
        let named = self
            .pipeline_or_on_disk(&thread.id)
            .filter(|pipeline| pipeline.kind == WorkKind::PullRequest)
            .and_then(|pipeline| pipeline.base_branch);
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
    /// tip to its commit, as a turn's last commit does.
    ///
    /// # Errors
    ///
    /// As [`Runner::open_thread`], [`thread::make`] and [`prepare`].
    pub(super) fn merge_base_into_thread(
        &self,
        id: &str,
        base: &str,
        label: &str,
    ) -> Result<Prepared> {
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
        let prepared = prepare(&tree, base, label)?;
        // The branch moved, by the commit of what was left or by the merge's: the record
        // follows it, so the push that comes next sends it.
        if let Some(head) = tree.head()? {
            thread::update(&self.repo, id, |stored| stored.tip = head)?;
        }
        Ok(prepared)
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
            && tree.abort_merge().is_ok()
        {
            MergeNote::forget(&tree);
        }
    }

    /// The conflict follow-up's prompt for a merge that stopped on `paths`, with the
    /// engineering standards block a follow-up of Postil's carries.
    pub(super) fn conflict_prompt(
        &self,
        label: &str,
        base: &str,
        prepared: (&[String], bool),
        untrusted: bool,
    ) -> String {
        let (paths, started) = prepared;
        let mut guidance = standards::RepoGuidance::discover(self.repo.root());
        if untrusted {
            guidance = guidance.without_worktree_docs();
        }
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
    /// [`Error::NoHome`]; as [`thread::open`] and [`prepare`]. The stage then fails, saying
    /// why, with its worktree as it was.
    pub(super) fn merge_for_stage(&self, pending: &mut Pending) -> Result<()> {
        let run_id = pending.run.state().header.id.clone();
        let Some((base, label)) = self.stage_merge(&pending.thread.id, &run_id) else {
            return Ok(());
        };
        let home = self.home.as_deref().ok_or(Error::NoHome)?;
        let tree = thread::open(&self.repo, home, &pending.thread)?;
        let prepared = prepare(&tree, &base, &label)?;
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
    /// the commit of `upstream`, where `a.txt` says "theirs" and `gone.txt` is changed: a
    /// merge of it stops on both, with markers in `a.txt` alone.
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
        let theirs = repo.commit_all("theirs").unwrap();
        git(root, &["checkout", "--quiet", "-b", "feature", "trunk"]);
        fs::write(root.join("a.txt"), "ours\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        repo.commit_all("ours").unwrap();
        (dir, repo, theirs)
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
    fn a_path_git_left_no_markers_in_is_the_agent_s_to_mark_and_an_abort_is_said() {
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

        // The merge taken back under Postil: the turn fails, saying so, and the note goes.
        repo.abort_merge().unwrap();
        let left = unfinished(&repo).unwrap();
        assert!(left.contains("is no longer under way"), "{left}");
        assert_eq!(unfinished(&repo), None);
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
