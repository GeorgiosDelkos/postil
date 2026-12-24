//! The projects of the window: the open one and those kept in the background, each with the one
//! runner of its repository, how a request reaches them, and the list of recent projects with
//! the Hub that follows it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use wry::http::{Method, StatusCode};

use super::cache::FileCache;
use super::http::{
    Reply, bad_request, json_or_error, not_allowed, parse_body, query_param, query_value, reply,
    to_json,
};
use super::views::{FolderRequest, LiveRun, RecentProject};
use super::{Project, Site, autopilot};
use crate::definitions::Definitions;
use crate::error::{Error, Result, error_chain};
use crate::hub::canonical_or_raw;
use crate::recent;
use crate::repo::Repo;
use crate::run::{PrChange, Runner};
use crate::settings::{self, Settings, TeamMemory};
use crate::sync::lock;

/// The git directory the repository at `path` shares with every working tree of its clone.
fn clone_of(path: &str) -> Option<PathBuf> {
    Repo::open(Path::new(path)).ok()?.shared_git_dir()
}

/// How many projects the background pool keeps before it closes an idle one to make room.
/// Busy projects are never closed for room: the pool grows past this instead, since closing
/// one would kill the user's live runs.
pub(super) const BACKGROUND_POOL: usize = 8;

/// How long a pipeline's next stage waits for a fresh reading of its agent's quota
/// ([`Site::stage_over_quota`]).
const QUOTA_WAIT: Duration = Duration::from_secs(20);

/// Takes the least recently used idle project out of a full background pool, sealed against new
/// runs ([`Runner::seal_if_idle`]), for the caller to close once the pool's lock is released.
/// `None` when there is room, or when every project in it is busy.
pub(super) fn evict_idle_when_full(
    bg: &mut std::collections::HashMap<PathBuf, Project>,
) -> Option<Project> {
    // A pipeline waiting at its gate is no run, but it keeps its project: closed, the gate
    // could not be answered here, and would no longer own its item in this process, so a
    // second pipeline could start for it.
    evict_when_full(
        bg,
        |project| project.used,
        |project| project.runner.seal_if_idle(),
    )
}

/// [`evict_idle_when_full`] over any pool: once the pool holds [`BACKGROUND_POOL`] or more,
/// takes out the entry `used` says was used longest ago of those `idle` accepts. `idle` is
/// asked in that order and no further than its first yes, as it may seal what it accepts.
pub(super) fn evict_when_full<T>(
    pool: &mut std::collections::HashMap<PathBuf, T>,
    used: impl Fn(&T) -> u64,
    mut idle: impl FnMut(&T) -> bool,
) -> Option<T> {
    if pool.len() < BACKGROUND_POOL {
        return None;
    }

    let mut order: Vec<(&PathBuf, &T)> = pool.iter().collect();
    order.sort_by_key(|(_, entry)| used(entry));
    let key = order
        .into_iter()
        .find(|(_, entry)| idle(entry))
        .map(|(key, _)| key.clone())?;

    pool.remove(&key)
}

impl Site {
    /// Returns a live [`Runner`] for `path` (reusing the open project or a background project, or
    /// lazily constructing a pooled background project without switching the UI's open repo).
    pub(crate) fn runner_for_repo(&self, path: &Path) -> Result<Arc<Runner>> {
        let repo = Repo::open(path)?;
        let root = repo.root().to_path_buf();

        // Hold the open lock for the whole lookup-or-create: `open_with_settings` checks the
        // background pool and then commits a fresh runner, so without it a runner made here
        // in between would land in the pool while the open project got a second one, and
        // two runners would drive the same repository.
        let _opening = lock(&self.open_lock);

        if let Some(open) = self
            .project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            && open.repo.root() == root
        {
            return Ok(Arc::clone(&open.runner));
        }

        if let Some(existing) = lock(&self.background_projects).get_mut(&root) {
            self.touch(existing);

            return Ok(Arc::clone(&existing.runner));
        }

        // Made with the pool's lock released: its runner reads the pipelines file under that
        // file's lock, which another window can hold for up to `files::LOCK_WAIT`, and the
        // Hub's and Autopilot's views read the pool. `open_lock`, held, keeps any other
        // project for the repository from being made meanwhile.
        let mut project = self.new_project(repo, None);
        self.touch(&mut project);

        let runner = Arc::clone(&project.runner);
        let evicted = {
            let mut bg = lock(&self.background_projects);
            // Checked under the pool's lock, which `shutdown` drains it under after it sets
            // `closing`: a runner put in now would be one nothing closes, its agents
            // outliving the window.
            if self.is_closing() {
                drop(bg);
                project.close();

                return Err(Error::Closing("the window"));
            }

            let evicted = evict_idle_when_full(&mut bg);
            bg.insert(root, project);
            evicted
        };
        if let Some(old) = evicted {
            old.close();
        }

        Ok(runner)
    }

    /// The runner a page's request addressed to the repository at `path` goes to (issues #301,
    /// #302): the open project's when `path` is it, else the background pool's, which `make`
    /// makes when none is live, as Autopilot's starts do ([`Site::runner_for_repo`]). Starting
    /// work there never switches the open project; an answer reaches whichever runner holds
    /// the run. A run id is a runner's own, so the repository and the id together address a
    /// run, and the same id in two repositories never meets.
    ///
    /// Only the open project and the repositories the Hub follows are reached: a page cannot
    /// make or drive a runner in any folder it names.
    ///
    /// # Errors
    ///
    /// [`Error::NotWatched`] for another repository, [`Error::NoSuchRequest`] when `make` is
    /// false and no runner of the window's is live there (so no run of it waits), and as
    /// [`Repo::open`] and [`Site::runner_for_repo`].
    pub(crate) fn watched_runner(&self, path: &str, make: bool) -> Result<Arc<Runner>> {
        let repo = self.watched_repo(path)?;
        if make {
            self.runner_for_repo(repo.root())
        } else {
            self.live_runner_at(repo.root()).ok_or(Error::NoSuchRequest)
        }
    }

    /// The repository at `path` when it is the open project or one the Hub follows, by its
    /// root: what [`Site::watched_runner`] may reach.
    ///
    /// # Errors
    ///
    /// [`Error::NotWatched`] for any other folder, and as [`Repo::open`].
    pub(crate) fn watched_repo(&self, path: &str) -> Result<Repo> {
        let given = Path::new(path);
        let open_root = self.repo().ok().map(|repo| repo.root().to_path_buf());
        let same = |a: &Path, b: &Path| {
            a == b
                || a.canonicalize()
                    .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
        };
        let is_open = |root: &Path| open_root.as_deref().is_some_and(|open| same(open, root));
        if !is_open(given) && !self.hub.is_monitored(path) {
            return Err(Error::NotWatched {
                path: given.to_path_buf(),
            });
        }

        let repo = Repo::open(given)?;
        // The root too, not only the folder given: a subdirectory is refused unless its
        // repository's root is followed.
        let root = repo.root();
        if !is_open(root) && !self.hub.is_monitored(&root.to_string_lossy()) {
            return Err(Error::NotWatched {
                path: given.to_path_buf(),
            });
        }

        Ok(repo)
    }

    /// The runner of the repository a request's `?repo=` names ([`Site::watched_runner`]), or
    /// the open project's when it names none, as before there were background runners.
    pub(crate) fn runner_in(&self, query: &str, make: bool) -> Result<Arc<Runner>> {
        match query_param(query, "repo")? {
            Some(path) => self.watched_runner(&path, make),
            None => self.open_project(|project| Arc::clone(&project.runner)),
        }
    }

    /// Every live project's root and runner: the open one, then the background pool's. Read
    /// under both locks at once, as a switch moves a project between the two
    /// ([`Site::commit_open_project`]): read one after the other, a project switched meanwhile
    /// would be listed twice or not at all. The runners are used once both locks are released.
    pub(super) fn live_runners(&self) -> Vec<(PathBuf, Arc<Runner>)> {
        let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
        let bg = lock(&self.background_projects);
        let open = project
            .iter()
            .map(|project| (project.repo.root().to_path_buf(), &project.runner));

        let pooled = bg
            .iter()
            .map(|(root, project)| (root.clone(), &project.runner));

        open.chain(pooled)
            .map(|(root, runner)| (root, Arc::clone(runner)))
            .collect()
    }

    /// How many pipelines have an agent at work, over every repository open or kept in the
    /// background, and the repositories they run in: what Autopilot's limits count. A
    /// pipeline that waits at its Plan Gate is in neither: it may wait there for days, and
    /// would hold its repository and a slot the whole time with nothing running.
    pub(super) fn running_pipeline_counts(&self) -> (usize, std::collections::HashSet<PathBuf>) {
        let mut total = 0usize;
        let mut running_repos = std::collections::HashSet::new();
        for (root, runner) in self.live_runners() {
            let count = runner.running_pipeline_count();
            if count > 0 {
                total += count;
                running_repos.insert(root);
            }
        }

        (total, running_repos)
    }

    /// The repositories, open or kept in the background, with a pipeline that waits at its
    /// Plan Gate.
    pub(super) fn repos_with_a_gate_waiting(&self) -> std::collections::HashSet<PathBuf> {
        self.live_runners()
            .into_iter()
            .filter(|(_, runner)| runner.has_pipeline_at_gate())
            .map(|(root, _)| root)
            .collect()
    }

    /// The runner of the window's project at `root`, open or in the background pool. Acquires
    /// `project.read()` then `background_projects` (matching `Site::live_runners`) without
    /// taking `open_lock`, so fast-pool plan routes never stall behind slow project switches.
    pub(super) fn live_runner_at(&self, root: &Path) -> Option<Arc<crate::run::Runner>> {
        let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
        let bg = lock(&self.background_projects);
        if let Some(p) = project.as_ref().filter(|p| p.repo.root() == root) {
            return Some(Arc::clone(&p.runner));
        }

        if let Some(p) = bg.get(root) {
            return Some(Arc::clone(&p.runner));
        }

        // Fallback for symlinked repository paths.
        let canonical = root.canonicalize().ok()?;
        if let Some(p) = project
            .as_ref()
            .filter(|p| p.repo.root().canonicalize().ok().as_ref() == Some(&canonical))
        {
            return Some(Arc::clone(&p.runner));
        }

        bg.iter().find_map(|(k, p)| {
            k.canonicalize()
                .ok()
                .filter(|c| c == &canonical)
                .map(|_| Arc::clone(&p.runner))
        })
    }

    /// Makes `repo` the open project and puts it first among the recent projects. A
    /// benchmark does not count as opening: a scripted run must not reorder the list.
    ///
    /// Opening the project that is open keeps its runner, and with it a run under way and
    /// the kept agent: the page only reloads. Opening another one stops the open project's
    /// agent, and `live` says whether to do that during a run (decided with the owner on
    /// 2026-11-23: the page asks first). The page workers answer requests side by side
    /// (`spawn_site_worker`), so the check is made again under the project's write lock, as
    /// the switch is made; a review's next stage, which starts without a request, counts as
    /// under way ([`Runner::busy`]). Opens are serialized by `open_lock`, which
    /// [`Site::runner_for_repo`] takes too, so a repository never gets two runners. Takes the
    /// runner's slot lock while it borrows the project; the runner never reaches back into the
    /// site.
    ///
    /// # Errors
    ///
    /// [`Error::RunInOpenProject`] when `live` is [`LiveRun::Refuse`], `repo` is another
    /// project, and the open project has a run or a review under way.
    pub(super) fn open(&self, repo: Repo, live: LiveRun) -> Result<()> {
        self.open_with_settings(repo, live, None)
    }

    pub(super) fn open_with_settings(
        &self,
        repo: Repo,
        live: LiveRun,
        settings: Option<&Settings>,
    ) -> Result<()> {
        // Serialize concurrent `open` calls without holding `self.project.write()` across disk
        // I/O, settings parsing, and runner/definitions construction.
        let _opening = lock(&self.open_lock);
        let same = {
            let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
            let open = project.as_ref();
            let same = open.is_some_and(|open| open.repo.root() == repo.root());
            if !same
                && matches!(live, LiveRun::Refuse)
                && open.is_some_and(|open| open.runner.busy())
            {
                return Err(Error::RunInOpenProject);
            }

            same
        };
        if same {
            let warning = self.record_recent(repo.root());
            let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = project.as_mut() {
                open.warning = warning;

                return Ok(());
            }
        }

        let team_memory = settings.map_or_else(
            || self.current_settings().team_memory(),
            Settings::team_memory,
        );
        let committed_repo = self.commit_open_project(repo, live, team_memory)?;
        let warning = self.record_recent(committed_repo.root());
        if warning.is_some() {
            let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = project.as_mut()
                && open.repo.root() == committed_repo.root()
            {
                open.warning = warning;
            }
        }

        Ok(())
    }

    fn record_recent(&self, root: &Path) -> Option<String> {
        self.restore_projects();
        let _recent = lock(&self.recent_lock);
        match (&self.recent_file, &self.bench) {
            (_, Some(_)) => None,
            (None, None) => Some(format!("recent projects are off: {}", Error::NoHome)),
            (Some(file), None) => recent::record(file, root)
                .err()
                .map(|error| error_chain(&error)),
        }
    }

    /// A project for `repo` with a runner of its own, and its index not started: the window
    /// starts it on open ([`Project::definitions`]), Autopilot's background runs never need it.
    fn new_project(&self, repo: Repo, warning: Option<String>) -> Project {
        let repo = Arc::new(repo);
        let runner = Runner::new(
            Arc::clone(&repo),
            self.agents.clone(),
            self.memory.clone(),
            self.signals.clone(),
            self.home.clone(),
            self.usage_file.clone(),
        );

        let hub_for_change = self.hub.clone();
        runner.set_pr_changed_callback(Arc::new(move |repo_root, url, change| {
            let root = repo_root.to_string_lossy();
            match change {
                PrChange::Ready => hub_for_change.mark_ready(&root, url),
                PrChange::Pushed(commit) => hub_for_change.follow_pr(&root, url, Some(commit)),
            }
        }));

        let (history, hub_changed) = (self.autopilot.clone(), Arc::clone(&self.signals.hub));
        runner.set_autopilot_ended_callback(Arc::new(move |repo_root, pipeline| {
            if let Some((outcome, detail)) = autopilot::step_outcome(pipeline)
                && history.record_step(repo_root, &pipeline.id, outcome, detail)
            {
                (hub_changed)();
            }
        }));

        // Read from the file at each step, which is rare: Autopilot turned off since its launch
        // takes no step. Paused, it is still on: a pause holds launches back, not the step of
        // a pipeline already launched.
        let settings_file = self.settings_file.clone();
        runner.set_autopilot_on_check(Arc::new(move || {
            settings_file
                .as_deref()
                .is_some_and(|file| settings::load(file).settings.autopilot().enabled)
        }));

        // Read at each step too, and from the settings alone: a command the repository's own
        // files gave would be one the checked work may have written.
        let settings_file = self.settings_file.clone();
        let root = runner.repo().root().to_path_buf();
        runner.set_check_command(Arc::new(move || {
            let settings = settings::load(settings_file.as_deref()?).settings;

            settings.autopilot().check_command(&root).map(str::to_owned)
        }));

        let hub_for_open = self.hub.clone();
        if let Some(weak_site) = self.self_weak.get().cloned() {
            let weak_space = std::sync::Weak::clone(&weak_site);
            let weak_open = std::sync::Weak::clone(&weak_site);
            let weak_request = std::sync::Weak::clone(&weak_site);
            let weak_quota = std::sync::Weak::clone(&weak_site);
            runner.set_quota_check(Arc::new(move |agent| {
                weak_quota.upgrade()?.stage_over_quota(agent, QUOTA_WAIT)
            }));
            runner.set_request_callback(Arc::new(move |repo_root, request| {
                if let Some(site) = weak_request.upgrade() {
                    site.on_run_request(repo_root, request);
                }
            }));
            runner.set_space_reclaimer(Arc::new(move |requesting_root, stop| {
                if let Some(site) = weak_space.upgrade() {
                    site.reclaim_space_from_other_repos(requesting_root, stop);
                }
            }));
            runner.set_pr_merged_callback(Arc::new(move |repo_root, pr_num, issues, skip_id| {
                if let Some(site) = weak_site.upgrade() {
                    site.on_pr_merged(repo_root, pr_num, issues, skip_id);
                }
            }));
            runner.set_pr_opened_callback(Arc::new(move |repo_root, opened| {
                if let Some(site) = weak_open.upgrade() {
                    site.on_pr_opened(repo_root, &opened);
                }
            }));
        } else {
            // Even before `start_background_services` runs (or in tests without background
            // daemons), immediately add newly opened PRs to the Hub PR list.
            runner.set_pr_opened_callback(Arc::new(move |repo_root, opened| {
                let _ = hub_for_open.record_opened_pr(repo_root, &opened);
            }));
        }

        Project {
            repo,
            runner,
            definitions: std::sync::OnceLock::new(),
            warning,
            file_cache: Arc::new(Mutex::new(FileCache::default())),
            notes_cache: Arc::new(Mutex::new(None)),
            used: 0,
        }
    }

    /// Attaches the Site-level cross-repo worktree eviction callback to any runners created
    /// before `self_weak` was initialized.
    pub(super) fn attach_space_reclaimer_to_existing(self: &Arc<Self>) {
        let make_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |requesting_root: &Path, stop: &dyn Fn() -> bool| {
                if let Some(site) = weak_site.upgrade() {
                    site.reclaim_space_from_other_repos(requesting_root, stop);
                }
            }) as crate::run::SpaceReclaimer
        };

        let make_merge_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(
                move |repo_root: &Path,
                      pr_num: Option<u64>,
                      issues: &[u64],
                      skip_id: Option<&str>| {
                    if let Some(site) = weak_site.upgrade() {
                        site.on_pr_merged(repo_root, pr_num, issues, skip_id);
                    }
                },
            ) as crate::run::PrMergedCallback
        };

        let make_open_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(
                move |repo_root: &Path, opened: crate::run::OpenedPullRequest| {
                    if let Some(site) = weak_site.upgrade() {
                        site.on_pr_opened(repo_root, &opened);
                    }
                },
            ) as crate::run::PrOpenedCallback
        };

        let make_request_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |repo_root: &Path, request: &crate::run::RunRequest| {
                if let Some(site) = weak_site.upgrade() {
                    site.on_run_request(repo_root, request);
                }
            }) as crate::run::RunRequestCallback
        };

        let make_quota_check = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |agent: &str| weak_site.upgrade()?.stage_over_quota(agent, QUOTA_WAIT))
                as crate::run::QuotaCheck
        };
        if let Some(project) = self
            .project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            project.runner.set_space_reclaimer(make_cb());
            project.runner.set_pr_merged_callback(make_merge_cb());
            project.runner.set_pr_opened_callback(make_open_cb());
            project.runner.set_request_callback(make_request_cb());
            project.runner.set_quota_check(make_quota_check());
        }

        for project in lock(&self.background_projects).values() {
            project.runner.set_space_reclaimer(make_cb());
            project.runner.set_pr_merged_callback(make_merge_cb());
            project.runner.set_pr_opened_callback(make_open_cb());
            project.runner.set_request_callback(make_request_cb());
            project.runner.set_quota_check(make_quota_check());
        }
    }

    /// Asks sibling pooled projects (and the open project when different from `requesting_root`)
    /// to evict build folders / idle worktrees when the shared volume drops below `room::FLOOR`,
    /// until `stop` says to stop ([`Runner::make_room_on_disk`]).
    fn reclaim_space_from_other_repos(&self, requesting_root: &Path, stop: &dyn Fn() -> bool) {
        let mut runners: Vec<Arc<Runner>> = lock(&self.background_projects)
            .iter()
            .filter(|(root, _)| root.as_path() != requesting_root)
            .map(|(_, project)| Arc::clone(&project.runner))
            .collect();
        if let Ok(open) = self.open_project(|project| {
            (project.repo.root() != requesting_root).then(|| Arc::clone(&project.runner))
        }) && let Some(runner) = open
        {
            runners.push(runner);
        }
        for runner in runners {
            if stop() || runner.evict_idle_for_space(stop) {
                break;
            }
        }
    }

    /// Marks `project` used now, for the background pool's least-recently-used order.
    fn touch(&self, project: &mut Project) {
        project.used = self.pool_uses.fetch_add(1, Ordering::Relaxed) + 1;
    }

    fn commit_open_project(
        &self,
        repo: Repo,
        live: LiveRun,
        team_memory: TeamMemory,
    ) -> Result<Arc<Repo>> {
        // A project the pool does not hold is made before the locks below are taken: its
        // runner reads the pipelines file under that file's lock, which another window can
        // hold for up to `files::LOCK_WAIT`, and every request reads `project`. The caller
        // holds `open_lock`, so until the switch only a shutdown takes the repository out of
        // the pool, and nothing puts it in.
        let root = repo.root().to_path_buf();
        let pooled = lock(&self.background_projects).contains_key(&root);
        let mut fresh = (!pooled).then(|| self.new_project(repo, None));
        let switched = self.switch_project(&root, &mut fresh, live);

        // Made for a switch that was refused: closed with no lock held.
        if let Some(unused) = fresh {
            unused.close();
        }

        let (repo_arc, restored_defs, to_close) = switched?;
        if let Some(defs) = restored_defs {
            defs.refresh();
        }

        // Switch `Memory` and close retired projects strictly outside both locks.
        self.memory.open_project(&repo_arc);
        if team_memory.enabled() {
            drop(self.memory.state());
        }

        for retired in to_close {
            retired.close();
        }

        Ok(repo_arc)
    }

    /// Makes the project at `root` the open one: the background pool's, or else `fresh`, which
    /// is taken only then. Returns its repository, the index it kept from an earlier time in
    /// the window, and the projects for the caller to close once no lock is held.
    fn switch_project(
        &self,
        root: &Path,
        fresh: &mut Option<Project>,
        live: LiveRun,
    ) -> Result<(Arc<Repo>, Option<Definitions>, Vec<Project>)> {
        // Transfer between `self.project` and `self.background_projects` under one lock pair
        // (`project.write()` -> `background_projects.lock()`) so a live project is never absent
        // from both collections during a switch, and check `self.is_closing()` under those locks
        // so a concurrent `Site::shutdown()` can neither race `bg` nor leave an orphaned runner.
        let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);

        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }

        if matches!(live, LiveRun::Refuse)
            && project.as_ref().is_some_and(|open| open.runner.busy())
        {
            return Err(Error::RunInOpenProject);
        }

        let mut bg = lock(&self.background_projects);

        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }

        // Neither only once a shutdown drained the pool, which the check above answered.
        let mut next = bg
            .remove(root)
            .or_else(|| fresh.take())
            .ok_or(Error::Closing("the window"))?;
        next.warning = None;
        let repo_arc = Arc::clone(&next.repo);

        // An index kept from an earlier time in the window looks at the files again, in the
        // caller; a project new to the window starts building its index at once.
        let restored_defs = next.definitions.get().cloned();
        if restored_defs.is_none() {
            drop(next.definitions());
        }

        let to_close = match project.replace(next) {
            Some(old) => self.retire(old, live, &mut bg),
            None => Vec::new(),
        };

        Ok((repo_arc, restored_defs, to_close))
    }

    /// What becomes of `old`, the project the window just left, as `live` says: returned to be
    /// closed once the caller holds no lock, or kept in the background pool `bg`, with the
    /// idle project that made room for it returned instead. Asked to stop, only a pipeline
    /// waiting at its gate keeps the project; else whatever is under way does, and a project
    /// with nothing under way is sealed as it is found idle ([`Runner::seal_if_idle`]).
    pub(super) fn retire(
        &self,
        mut old: Project,
        live: LiveRun,
        bg: &mut std::collections::HashMap<PathBuf, Project>,
    ) -> Vec<Project> {
        let close = match live {
            LiveRun::Stop => old.runner.busy() || !old.runner.has_active_pipeline(),
            LiveRun::Refuse | LiveRun::KeepBackground => old.runner.seal_if_idle(),
        };
        if close {
            return vec![old];
        }

        old.forget_replies();
        self.touch(&mut old);

        let evicted = evict_idle_when_full(bg);
        bg.insert(old.repo.root().to_path_buf(), old);

        evicted.into_iter().collect()
    }

    pub(super) fn respond_recent(&self, method: &Method, query: &str) -> Reply {
        match *method {
            Method::GET => reply(StatusCode::OK, "application/json", self.recent()),
            Method::DELETE => match query_value(query, "path").filter(|path| !path.is_empty()) {
                Some(path) => json_or_error(self.remove_recent(&path)),
                None => bad_request("expected ?path=<percent-encoded path>"),
            },
            _ => not_allowed("GET the recent projects or DELETE ?path=<path>"),
        }
    }

    fn recent(&self) -> Vec<u8> {
        let _recent = lock(&self.recent_lock);
        self.recent_unlocked()
    }

    fn recent_unlocked(&self) -> Vec<u8> {
        let listed = self.recent_file.as_deref().map(recent::list);
        // `exists` checks each folder on the request thread. A folder on a network volume that
        // is gone can make that slow; accepted, as ten checks on local disks take microseconds.
        let projects: Vec<RecentProject> = listed
            .unwrap_or_default()
            .into_iter()
            .map(|path| {
                let folder = Path::new(&path);
                RecentProject {
                    name: folder
                        .file_name()
                        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
                    exists: folder.is_dir(),
                    path,
                }
            })
            .collect();
        to_json(&projects)
    }

    pub(super) fn remove_recent(&self, path: &str) -> Result<Vec<u8>> {
        let recent = lock(&self.recent_lock);
        if self.bench.is_none()
            && let Some(file) = self.recent_file.as_deref()
        {
            recent::remove(file, path)?;
        }

        let reply = self.recent_unlocked();
        drop(recent);
        if self.bench.is_none() {
            self.hub.remove_repo(path);
            self.issue_eval.clear_repo(path);

            // Another working tree of the same clone may be a project, which the Hub left out
            // while it listed this one: it is followed now, not only at the next start.
            if let Some(file) = self.recent_file.as_deref() {
                self.follow_projects(&recent::list(file));
            }
        }

        Ok(reply)
    }

    /// The reply to `POST /api/open` and `POST /api/init`: makes the folder in the body the
    /// open project, through `open_repo` (`Repo::open`, or `Repo::init` to make it a
    /// repository first), and answers `{}`. The page then reloads.
    pub(super) fn open_folder(
        &self,
        body: &[u8],
        open_repo: fn(&Path) -> Result<Repo>,
    ) -> Result<Vec<u8>> {
        let request: FolderRequest = parse_body(body, Error::BadRequest)?;
        let live = if request.keep_background {
            LiveRun::KeepBackground
        } else if request.stop {
            LiveRun::Stop
        } else {
            LiveRun::Refuse
        };
        // Refuse before running `open_repo` (`Repo::init` creates `.git/` on disk) if a live
        // run in a different open project would reject the switch anyway. Snapshot the open
        // root and drop `self.project`'s read lock before running `Repo::open` (`git rev-parse`).
        if matches!(live, LiveRun::Refuse) {
            let busy_root = {
                let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
                project
                    .as_ref()
                    .filter(|open| open.runner.busy())
                    .map(|open| open.repo.root().to_path_buf())
            };
            if let Some(open_root) = busy_root {
                let same_repo =
                    Repo::open(&request.path).is_ok_and(|r| r.root() == open_root.as_path());
                if !same_repo {
                    return Err(Error::RunInOpenProject);
                }
            }
        }

        self.open(open_repo(&request.path)?, live)?;
        self.watch_open_project();

        Ok(b"{}".to_vec())
    }

    /// Adds the repository at `root`, about to be followed from the Hub, to the projects: the
    /// Hub follows projects only. A benchmark changes no list.
    pub(super) fn add_project(&self, root: &Path) -> Result<()> {
        self.restore_projects();
        let _recent = lock(&self.recent_lock);
        match self.recent_file.as_deref() {
            Some(file) if self.bench.is_none() => recent::add(file, root),
            _ => Ok(()),
        }
    }

    /// Makes the Hub follow the projects and nothing else, at start: a repository it lists that
    /// is no project is taken off it, and a project it does not list is added when it syncs with
    /// GitHub ([`HubManager::watch_opened`]). Every change made to one list since is made to
    /// the other, so this finds a difference only in lists an older Postil wrote, or in one
    /// edited or lost. A list of projects that cannot be read or saved changes nothing.
    ///
    /// A repository of the Hub becomes a project instead of being taken off when the list may
    /// miss it for no choice of the engineer's: an older Postil may have cut the list
    /// ([`recent::OLD_LIMIT`]), or a worktree of it is a project.
    pub(super) fn link_projects(&self) {
        let Some((projects, followed)) = self.restore_projects() else {
            return;
        };

        let kept: HashSet<String> = projects.iter().map(|path| canonical_or_raw(path)).collect();
        let strays: Vec<&String> = followed
            .iter()
            .filter(|path| !kept.contains(&canonical_or_raw(path)))
            .collect();
        let maybe_cut = projects.len() == recent::OLD_LIMIT;
        // Read only when there is a stray to compare: opening a repository runs git.
        let clones: HashSet<PathBuf> = if strays.is_empty() {
            HashSet::new()
        } else {
            projects.iter().filter_map(|path| clone_of(path)).collect()
        };

        for path in strays {
            let is_project = maybe_cut || clone_of(path).is_some_and(|dir| clones.contains(&dir));
            if is_project && self.add_project(Path::new(path)).is_ok() {
                continue;
            }

            self.hub.remove_repo(path);
            self.issue_eval.clear_repo(path);
        }

        self.follow_projects(&projects);
    }

    /// The projects, and the repositories the Hub lists. Projects that are missing or cannot be
    /// read are made again from the Hub's first ([`recent::list_or_restore`]), so every write of
    /// the list calls this before: it would replace a damaged one by its own entry alone.
    /// `None` in a benchmark, with no configuration directory, and for a list this build cannot
    /// read or save.
    fn restore_projects(&self) -> Option<(Vec<String>, Vec<String>)> {
        let file = self
            .recent_file
            .as_deref()
            .filter(|_| self.bench.is_none())?;
        let followed = self.hub.listed_paths();
        let _recent = lock(&self.recent_lock);
        let projects = recent::list_or_restore(file, &followed).ok()??;

        Some((projects, followed))
    }

    /// Lists on the Hub each of `projects` it does not list, as opening it would.
    fn follow_projects(&self, projects: &[String]) {
        for path in projects {
            if self.hub.is_monitored(path) {
                continue;
            }

            // A folder no longer a repository opens as the one around it, which is no project.
            if let Ok(repo) = Repo::open(Path::new(path))
                && repo.root() == Path::new(path)
            {
                self.hub.watch_opened(&Arc::new(repo));
            }
        }
    }

    /// Lists the project the engineer just opened on the Hub, selected, when it is not listed
    /// and syncs with GitHub ([`HubManager::watch_opened`]), so the page, reloading into it,
    /// shows its issues and pull requests. Opening is the engineer's act, so one they removed
    /// from the Hub is listed again; a benchmark changes no list.
    pub(super) fn watch_open_project(&self) {
        if self.bench.is_some() {
            return;
        }
        if let Ok(repo) = self.repo() {
            self.hub.watch_opened(&repo);
        }
    }
}
