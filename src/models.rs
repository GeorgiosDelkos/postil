//! The models each agent offers, asked of the agent itself, for the model selects of the
//! settings dialog and the startup wizard (docs/design.md, "Agents").
//!
//! An agent's list changes with its releases, so it is never written down here: a probe
//! starts the agent, opens a session (`initialize`, `session/new`), reads the model select it
//! reports, and stops it. Probes run on threads of their own, since one takes seconds (Claude's
//! adapter starts through `npx`) and the page's workers are few (four); the page asks again while a
//! probe runs.
//!
//! The site asks the agents turned on as the app loads, so their lists are there when a dialog
//! opens. A list older than [`LIST_TTL`] is asked for again by the next query, which is served
//! the old one meanwhile: the app may run for days, and an agent updated in that time offers
//! other models.
//!
//! The effort levels depend on the model, so they are read by setting a session to each model
//! asked about, which sends no prompt. The page asks only about the models in use or being
//! picked, and what was read is kept: a later question about another model probes again, for
//! that model alone, and the report served meanwhile stays as it was.
//!
//! # Invariants
//!
//! Reports are kept by command, so editing a custom agent's command probes it again, and an
//! agent the wizard has not saved yet can be probed. Each entry names the id of the latest
//! probe started for it, and only that probe may store its result or its [`Stopper`]. Ids are
//! never reused, so a probe that a rescan replaced cannot overwrite the newer result,
//! whichever finishes last.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::acp::{Agent, Launch, ModelOption, Opened, SessionAsk, Stopper};
use crate::agents::Scanner;
use crate::effort::{EffortOffer, EffortView};
use crate::error::{Error, error_chain};
use crate::sync::lock;

/// How long each start-up step of a probe (`initialize`, `session/new`) may take. Arbitrary:
/// Claude's adapter took several seconds through `npx` on 2026-11-26, and a first `npx`
/// download takes longer; an agent waiting for a sign-in never answers.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a failed probe's report is served before the next query probes again. Arbitrary:
/// long enough that a dialog polling every 250 ms does not start an agent on each poll, short
/// enough that the list appears soon after the engineer signs in.
const FAILED_TTL: Duration = Duration::from_secs(5);

/// How old a list may be before the next query asks the agent again. Arbitrary: agents gain
/// models with their releases, days apart, and asking costs an agent's start.
const LIST_TTL: Duration = Duration::from_hours(1);

/// What is known of the models an agent offers.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(tag = "status", rename_all = "lowercase")]
pub(crate) enum ModelReport {
    /// A probe runs.
    Loading,
    /// The agent's model select: the model in effect and the ones offered, in its order. No
    /// options means the agent offers no model choice.
    Ready {
        current: Option<String>,
        options: Vec<ModelOption>,
        /// By model id, the effort setting of each model asked about; an empty id is the
        /// agent's own default. `None` for one that could not be read.
        effort: BTreeMap<String, Option<EffortView>>,
    },
    /// The probe failed; the text says why, as an error message does.
    Failed { error: String },
}

impl ModelReport {
    /// Whether a probe has still to say something of the agent or of `models`' effort.
    pub(crate) fn lacks(&self, models: &[String]) -> bool {
        match self {
            Self::Loading => true,
            Self::Ready { effort, .. } => models.iter().any(|model| !effort.contains_key(model)),
            Self::Failed { .. } => false,
        }
    }
}

/// What a query says of one agent.
#[derive(Debug, Clone)]
pub(crate) struct Answer {
    pub(crate) report: ModelReport,
    /// Whether a probe of the agent runs, so that `report` may soon be another.
    pub(crate) asking: bool,
}

/// A probe: the agent's command, the models whose effort is asked and the search path in, its
/// report out. It hands the agent's [`Stopper`] to the callback once the agent's process runs,
/// so [`ModelProber::close`] can stop it.
type ProbeFn = Arc<dyn Fn(&str, &[String], &OsStr, &dyn Fn(Stopper)) -> ModelReport + Send + Sync>;

/// Probes agents for their models in the background, and keeps what they reported (module
/// docs, "Invariants").
pub(crate) struct ModelProber {
    probe: ProbeFn,
    /// Where agents' programs are looked for; a probe waits for its scan.
    agents: Scanner,
    /// The reports kept and the probes under way. A poisoned lock is taken as it is: every
    /// change under the lock is a map operation or an assignment, so a panic cannot leave
    /// an entry half-written.
    state: Arc<Mutex<State>>,
    /// How long a failed report is served. Always [`FAILED_TTL`] outside tests.
    failed_ttl: Duration,
    /// How old a list may be. Always [`LIST_TTL`] outside tests.
    list_ttl: Duration,
    /// Every probe thread started, so a test can wait for the probes it started.
    #[cfg(test)]
    threads: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Debug, Default)]
struct State {
    /// The id the next probe gets.
    next_probe: u64,
    /// By the agent's command.
    entries: HashMap<String, Cached>,
    /// Whether the prober was closed: no probe starts any more.
    closed: bool,
}

impl State {
    /// `command`'s entry, while probe number `probe` is its latest.
    fn current(&mut self, command: &str, probe: u64) -> Option<&mut Cached> {
        self.entries
            .get_mut(command)
            .filter(|entry| entry.probe == probe)
    }
}

#[derive(Debug)]
struct Cached {
    /// The id of the latest probe started for this entry.
    probe: u64,
    /// The models whose effort that probe reads, while it runs.
    reading: Option<Vec<String>>,
    /// The models whose effort could not be read as their probe failed, or its agent went:
    /// served as unread, and asked for again once the report is [`FAILED_TTL`] old.
    retry: Vec<String>,
    /// Whether that probe asks anew for a list grown old, with the effort read before it.
    refresh: bool,
    /// When a report was last stored, a failed probe's too.
    updated: Instant,
    /// When the list and the effort read with it were first got, or last refreshed. A probe for
    /// more effort leaves it, as what was read before is no newer for it.
    listed: Instant,
    /// The running probe's agent, from its start until its report is stored.
    stopper: Option<Stopper>,
    report: ModelReport,
}

impl ModelProber {
    /// A prober whose probes start real agents. Starts nothing until asked.
    pub(crate) fn live(agents: Scanner) -> Self {
        Self::new(agents, probe_models)
    }

    /// A prober whose probes call `probe`.
    fn new(
        agents: Scanner,
        probe: impl Fn(&str, &[String], &OsStr, &dyn Fn(Stopper)) -> ModelReport + Send + Sync + 'static,
    ) -> Self {
        Self {
            probe: Arc::new(probe),
            agents,
            state: Arc::new(Mutex::new(State::default())),
            failed_ttl: FAILED_TTL,
            list_ttl: LIST_TTL,
            #[cfg(test)]
            threads: Mutex::new(Vec::new()),
        }
    }

    /// The report for each command of `asked`, in order, each with the models whose effort is
    /// asked. Starts a probe for a command never probed, or whose last probe failed more than
    /// [`FAILED_TTL`] ago; a first probe in flight reports [`ModelReport::Loading`]. A report
    /// that lacks the effort of a model is served as it is, and a probe started for the
    /// models it lacks unless one runs, and again for one whose probe failed more than
    /// [`FAILED_TTL`] ago. A list older than [`LIST_TTL`] is served too, while a probe asks for
    /// it anew. Does not wait for a probe or for the agent scan. Starts nothing once closed.
    pub(crate) fn query(&self, asked: &[(&str, &[String])]) -> Vec<Answer> {
        let mut to_start = Vec::new();
        let answers: Vec<Answer> = {
            let mut state = lock(&self.state);
            let closed = state.closed;
            asked
                .iter()
                .map(|&(command, models)| {
                    let kept = state.entries.get(command).filter(|entry| {
                        !matches!(entry.report, ModelReport::Failed { .. })
                            || entry.updated.elapsed() < self.failed_ttl
                    });
                    let report = kept.map_or(ModelReport::Loading, |entry| entry.report.clone());
                    let reading = kept.is_some_and(|entry| entry.reading.is_some());
                    let unread = kept.map_or_default(|entry| entry.retry.clone());
                    let retry = kept
                        .filter(|entry| entry.updated.elapsed() >= self.failed_ttl)
                        .map_or(&[][..], |_| unread.as_slice());
                    let again = models.iter().any(|model| retry.contains(model));
                    // A refresh that failed is tried again as any failed probe is.
                    let refresh = kept.is_some_and(|entry| {
                        matches!(entry.report, ModelReport::Ready { .. })
                            && entry.listed.elapsed() >= self.list_ttl
                            && entry.updated.elapsed() >= self.failed_ttl
                    });
                    let listed = kept.map_or_else(Instant::now, |entry| entry.listed);
                    let known = kept.is_some() && !again && !refresh && !report.lacks(models);
                    if closed || reading || known {
                        return Answer {
                            report,
                            asking: reading,
                        };
                    }

                    let mut lacking = models.to_vec();
                    if let ModelReport::Ready { effort, .. } = &report {
                        if refresh {
                            // Read again too, so none goes missing as the new list comes in.
                            let read = effort.iter().filter(|(_, view)| view.is_some());
                            let read = read.map(|(model, _)| model.clone());
                            lacking.extend(read.filter(|model| !models.contains(model)));
                        } else {
                            lacking.retain(|model| {
                                retry.contains(model) || !effort.contains_key(model)
                            });
                        }
                    }

                    let probe = state.next_probe;
                    state.next_probe += 1;
                    let entry = Cached {
                        probe,
                        reading: Some(lacking.clone()),
                        retry: unread,
                        refresh,
                        updated: Instant::now(),
                        listed,
                        stopper: None,
                        report: report.clone(),
                    };
                    state.entries.insert(command.to_owned(), entry);
                    to_start.push((command, lacking, probe));

                    Answer {
                        report,
                        asking: true,
                    }
                })
                .collect()
        };

        for (command, models, probe) in to_start {
            self.start(command, models, probe);
        }

        answers
    }

    /// Forgets every report, so the next query probes again (an agent's list changes with
    /// an update), and stops the probes in flight: their results would be dropped. A probe
    /// whose agent has not started yet is stopped as it starts ([`keep_stopper`]).
    pub(crate) fn rescan(&self) {
        let entries = std::mem::take(&mut lock(&self.state).entries);
        for stopper in entries.into_values().filter_map(|entry| entry.stopper) {
            stopper.stop();
        }
    }

    /// Stops every probe in flight, as [`ModelProber::rescan`] does. Waits only for each
    /// `kill`, not for the probes' threads. No probe starts after: the site calls it as it
    /// closes, and the query it makes as the app loads may come later still.
    pub(crate) fn close(&self) {
        lock(&self.state).closed = true;
        self.rescan();
    }

    /// Starts probe number `probe` of `command`, which reads `models`' effort, on its own
    /// thread.
    fn start(&self, command: &str, models: Vec<String>, probe: u64) {
        let probe_fn = Arc::clone(&self.probe);
        let agents = self.agents.clone();
        let shared = Arc::clone(&self.state);
        let key = command.to_owned();
        let run = move || {
            // Blocks until the login shell has said where programs are, a few seconds at most
            // and only once per app.
            let search_path = agents.wait();
            if lock(&shared).current(&key, probe).is_none() {
                return;
            }

            let started = |stopper: Stopper| keep_stopper(&shared, &key, probe, stopper);
            let report = crate::panics::catch(|| probe_fn(&key, &models, &search_path, &started))
                .unwrap_or_else(|error| ModelReport::Failed { error });
            store(&shared, &key, probe, report);
        };
        let spawned = std::thread::Builder::new()
            .name("model-probe".to_owned())
            .spawn(run);
        match spawned {
            Ok(handle) => {
                #[cfg(test)]
                lock(&self.threads).push(handle);
                // Outside tests nothing waits for a probe: it reports through `store`.
                #[cfg(not(test))]
                drop(handle);
            }
            Err(error) => store(
                &self.state,
                command,
                probe,
                ModelReport::Failed {
                    error: format!(
                        "cannot start a thread to ask the agent for its models: {error}"
                    ),
                },
            ),
        }
    }

    /// Replaces how long a failed report is served, so a test can see it kept or expired
    /// without waiting.
    #[cfg(test)]
    pub(crate) fn with_failed_ttl(mut self, ttl: Duration) -> Self {
        self.failed_ttl = ttl;
        self
    }

    /// Replaces how old a list may be, so a test can see it asked for again without waiting.
    #[cfg(test)]
    pub(crate) fn with_list_ttl(mut self, ttl: Duration) -> Self {
        self.list_ttl = ttl;
        self
    }

    /// The reports of [`ModelProber::query`] alone.
    #[cfg(test)]
    fn reports(&self, asked: &[(&str, &[String])]) -> Vec<ModelReport> {
        let answers = self.query(asked);

        answers.into_iter().map(|answer| answer.report).collect()
    }

    /// How many probes were started so far.
    #[cfg(test)]
    pub(crate) fn probes_started(&self) -> u64 {
        lock(&self.state).next_probe
    }

    /// Waits until every probe thread started so far has stored or dropped its result.
    #[cfg(test)]
    pub(crate) fn join_probes(&self) {
        let threads = std::mem::take(&mut *lock(&self.threads));
        for handle in threads {
            handle.join().expect("a model probe thread panicked");
        }
    }
}

impl fmt::Debug for ModelProber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.state);
        f.debug_struct("ModelProber")
            .field("probes_started", &state.next_probe)
            .field("cached", &state.entries.len())
            .finish_non_exhaustive()
    }
}

/// Keeps `stopper` with `command`'s entry while probe number `probe` is the entry's latest,
/// so a close or rescan can stop its agent; stops it at once when a rescan or a close took
/// the entry, or a newer probe replaced this one, meanwhile.
fn keep_stopper(state: &Mutex<State>, command: &str, probe: u64, stopper: Stopper) {
    if let Some(entry) = lock(state).current(command, probe) {
        entry.stopper = Some(stopper);

        return;
    }

    // Stopped after the lock: it runs `/bin/kill`.
    stopper.stop();
}

/// Stores `report` as `command`'s when probe number `probe` is still the entry's latest, and
/// drops it otherwise. The effort read before is kept, and a probe that failed for more of it
/// leaves the report there was. A probe that refreshed the list replaces the effort too, as the
/// agent may be another version. A model the probe was to read and did not is marked unread, to
/// be asked for again, unless its effort is known from before.
fn store(state: &Mutex<State>, command: &str, probe: u64, report: ModelReport) {
    if let Some(entry) = lock(state).current(command, probe) {
        let read = entry.reading.take().unwrap_or_default();
        let before = std::mem::replace(&mut entry.report, report);
        let mut found = BTreeMap::new();
        if let ModelReport::Ready { effort, .. } = &mut entry.report {
            found = std::mem::take(effort);
        }

        let answered = matches!(entry.report, ModelReport::Ready { .. });
        let refreshed = answered && entry.refresh;
        if refreshed || !matches!(before, ModelReport::Ready { .. }) {
            entry.listed = Instant::now();
        }

        let mut known = BTreeMap::new();
        if let ModelReport::Ready { effort, .. } = &before
            && !refreshed
        {
            known.clone_from(effort);
            if !answered {
                entry.report = before;
            }
        }

        if let ModelReport::Ready { effort, .. } = &mut entry.report {
            if refreshed {
                // One the agent no longer has goes. A model still asked about is then lacking,
                // and the next query reads it as any other.
                entry.retry.clear();
                found.retain(|_, view| view.is_some());
                *effort = found;
            } else {
                entry.retry.retain(|model| !read.contains(model));
                let unread = |model: &String| {
                    !found.contains_key(model) && !matches!(known.get(model), Some(Some(_)))
                };
                let unread: Vec<String> = read.into_iter().filter(unread).collect();
                for model in unread {
                    known.insert(model.clone(), None);
                    entry.retry.push(model);
                }

                known.append(&mut found);
                *effort = known;
            }
        }

        entry.updated = Instant::now();
        entry.stopper = None;
    }
}

/// Private `0o700` per-probe directory outside any project, removed on drop so unsandboxed
/// model probes never share a predictable temp directory with other local users.
struct ProbeDir(std::path::PathBuf);

impl ProbeDir {
    fn create() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt as _;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);

        let pid = std::process::id();

        for _ in 0..16 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("postil-models-{pid}-{seq}"));
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not create a unique model probe directory",
        ))
    }
}

impl Drop for ProbeDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

/// Starts the agent `command` in a private temporary directory, opens a session, and reports the
/// model select it offers and the effort of `models`. The agent is stopped when the report is
/// made, as dropping it does.
fn probe_models(
    command: &str,
    models: &[String],
    search_path: &OsStr,
    started: &dyn Fn(Stopper),
) -> ModelReport {
    let failed = |error: String| ModelReport::Failed { error };
    // A private per-probe folder outside any project so the probe's session sees no repository
    // and cannot read untrusted files planted in a shared temp directory.
    let cwd = match ProbeDir::create() {
        Ok(dir) => dir,
        Err(error) => return failed(format!("cannot make the probe folder: {error}")),
    };
    let launch = Launch {
        command,
        cwd: &cwd.0,
        search_path,
        mcp_servers: &[],
        timeout: PROBE_TIMEOUT,
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        // The probe sends no prompt.
        read_only: false,
    };
    // The session's events (an agent may announce its commands) are not needed.
    let starting = match Agent::spawn(&launch, drop) {
        Ok(starting) => starting,
        Err(error) => return failed(error_chain(&error)),
    };
    started(starting.stopper());

    match starting.open_session(&SessionAsk::default()) {
        Ok(Opened { agent, .. }) => ModelReport::Ready {
            current: agent.model().map(str::to_owned),
            options: agent.offered_models().to_vec(),
            effort: effort_of(&agent, models),
        },
        Err(error) => failed(error_chain(&error)),
    }
}

/// The effort setting of each of `models`, asked of `agent`, whose session is as it opened:
/// `None` for a model the agent does not take. One that exits or falls silent is asked about no
/// further model, and those are left out, to be read by another probe.
fn effort_of(agent: &Agent, models: &[String]) -> BTreeMap<String, Option<EffortView>> {
    let view = |offer: Option<&EffortOffer>| offer.map_or_default(EffortOffer::view);
    // The agent's own default first: the session is on it until a model is set.
    let default = view(agent.effort_offer());

    let mut read = BTreeMap::new();
    if models.iter().any(String::is_empty) {
        read.insert(String::new(), Some(default));
    }

    for model in models.iter().filter(|model| !model.is_empty()) {
        let offer = match agent.effort_offer_of(model, PROBE_TIMEOUT) {
            Ok(offer) => Some(view(offer.as_ref())),
            Err(Error::AgentExited { .. } | Error::AgentSilent { .. }) => break,
            Err(_) => None,
        };
        read.insert(model.clone(), offer);
    }

    read
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::mpsc;

    use super::*;

    fn ready(current: &str) -> ModelReport {
        ModelReport::Ready {
            current: Some(current.to_owned()),
            options: Vec::new(),
            effort: BTreeMap::new(),
        }
    }

    fn failed() -> ModelReport {
        ModelReport::Failed {
            error: "not signed in".to_owned(),
        }
    }

    /// A prober whose probes report what `probe` returns for the command, and count calls.
    fn counting(
        probe: impl Fn(&str) -> ModelReport + Send + Sync + 'static,
    ) -> (ModelProber, Arc<Mutex<u32>>) {
        let calls = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&calls);
        let prober = ModelProber::new(Scanner::new(OsString::new), move |command, _, _, _| {
            *lock(&counter) += 1;
            probe(command)
        });

        (prober, calls)
    }

    #[test]
    fn a_ready_report_is_kept_across_queries_and_a_rescan_probes_again() {
        let (prober, calls) = counting(ready);
        assert_eq!(
            prober.reports(&[("a", &[]), ("b", &[])]),
            [ModelReport::Loading, ModelReport::Loading]
        );
        prober.join_probes();
        assert_eq!(
            prober.reports(&[("a", &[]), ("b", &[])]),
            [ready("a"), ready("b")]
        );
        prober.join_probes();
        assert_eq!(
            *lock(&calls),
            2,
            "a ready report is served, not probed again"
        );

        prober.rescan();
        assert_eq!(prober.reports(&[("a", &[])]), [ModelReport::Loading]);
        prober.join_probes();
        assert_eq!(*lock(&calls), 3);
    }

    /// An app that runs for days shows the models of an agent updated meanwhile: the old list
    /// is served while the agent is asked, and stays when it cannot say.
    #[test]
    fn a_list_grown_old_is_served_while_the_agent_is_asked_anew() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&calls);
        let prober = ModelProber::new(Scanner::new(OsString::new), move |_, models, _, _| {
            let mut calls = lock(&asked);
            calls.push(models.to_vec());
            let current = match calls.len() {
                1 => "opus-5-5",
                2 => return failed(),
                _ => "opus-5-6",
            };

            ModelReport::Ready {
                current: Some(current.to_owned()),
                options: Vec::new(),
                effort: models
                    .iter()
                    .map(|model| {
                        // The version updated to no longer has "fast".
                        let gone = current == "opus-5-6" && model == "fast";
                        (model.clone(), (!gone).then(EffortView::default))
                    })
                    .collect(),
            }
        })
        .with_failed_ttl(Duration::ZERO)
        .with_list_ttl(Duration::ZERO);
        let both = ["pro", "fast"].map(str::to_owned);
        let ask = |models: &[String]| {
            let answer = prober.query(&[("a", models)]).remove(0);
            prober.join_probes();
            assert!(answer.asking);

            answer.report
        };
        let shown = |report: ModelReport| {
            let ModelReport::Ready {
                current, effort, ..
            } = report
            else {
                panic!("a list there was stays: {report:?}");
            };
            assert!(effort.values().all(Option::is_some), "{effort:?}");

            (current.unwrap(), effort.into_keys().collect::<Vec<_>>())
        };

        let all = vec!["fast".to_owned(), "pro".to_owned()];
        let pro = &both[..1];
        assert_eq!(ask(&both), ModelReport::Loading);
        assert_eq!(shown(ask(pro)), ("opus-5-5".to_owned(), all.clone()));
        // The second probe failed: the list and the effort it was to read are still there.
        assert_eq!(shown(ask(pro)), ("opus-5-5".to_owned(), all));
        // The third did not, and read the effort known before again.
        assert_eq!(shown(ask(pro)), ("opus-5-6".to_owned(), pro.to_vec()));
        let read = ["pro", "fast"].map(str::to_owned);
        assert_eq!(lock(&calls)[1..3], [read.to_vec(), read.to_vec()]);
    }

    #[test]
    fn a_closed_prober_starts_no_probe() {
        let (prober, calls) = counting(ready);
        prober.close();
        let answer = prober.query(&[("a", &[])]).remove(0);
        prober.join_probes();
        assert!(!answer.asking);
        assert_eq!(*lock(&calls), 0);
    }

    #[test]
    fn a_probe_that_panics_is_a_failed_report() {
        let (prober, _) = counting(|_| panic!("no models"));
        prober.reports(&[("a", &[])]);
        prober.join_probes();
        let report = prober.reports(&[("a", &[])]);
        assert!(
            matches!(&report[..], [ModelReport::Failed { error }] if error.contains("no models")),
            "{report:?}"
        );
    }

    #[test]
    fn a_failed_report_is_served_until_it_expires() {
        let (kept, calls) = counting(|_| failed());
        kept.reports(&[("a", &[])]);
        kept.join_probes();
        assert_eq!(kept.reports(&[("a", &[])]), [failed()]);
        assert_eq!(*lock(&calls), 1, "within the time a failure is kept");

        let (expiring, calls) = counting(|_| failed());
        let expiring = expiring.with_failed_ttl(Duration::ZERO);
        expiring.reports(&[("a", &[])]);
        expiring.join_probes();
        assert_eq!(expiring.reports(&[("a", &[])]), [ModelReport::Loading]);
        expiring.join_probes();
        assert_eq!(*lock(&calls), 2, "an expired failure is probed again");
    }

    /// A model a probe was to read and did not is served as unread, and asked for again once
    /// that is old; one the agent does not take is not.
    #[test]
    fn an_effort_a_lost_probe_left_unread_is_asked_for_again() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&calls);
        let prober = ModelProber::new(Scanner::new(OsString::new), move |_, models, _, _| {
            let mut calls = lock(&asked);
            calls.push(models.to_vec());
            let effort = match calls.len() {
                1 => vec![("gone", None)],
                2 => return failed(),
                _ => vec![("pro", Some(EffortView::default()))],
            };

            ModelReport::Ready {
                current: None,
                options: Vec::new(),
                effort: effort
                    .into_iter()
                    .map(|(model, view)| (model.to_owned(), view))
                    .collect(),
            }
        })
        .with_failed_ttl(Duration::ZERO);
        let models = ["gone", "pro"].map(str::to_owned);
        let ask = || {
            let report = prober.reports(&[("a", &models)]).remove(0);
            prober.join_probes();

            report
        };

        assert_eq!(ask(), ModelReport::Loading);
        for _ in 0..2 {
            let ModelReport::Ready { effort, .. } = ask() else {
                panic!("the report there was stays");
            };
            assert_eq!(effort["pro"], None);
        }
        let ModelReport::Ready { effort, .. } = ask() else {
            panic!("a report");
        };
        assert_eq!(effort["pro"], Some(EffortView::default()));
        assert_eq!(effort["gone"], None);

        let pro = || vec!["pro".to_owned()];
        assert_eq!(*lock(&calls), [models.to_vec(), pro(), pro()]);
    }

    #[test]
    fn a_probe_replaced_by_a_rescan_does_not_overwrite_the_newer_result() {
        // The first probe to run says so on `entered` and waits for `release`, then reports
        // "old"; any later probe reports "new" at once.
        let (release, gate) = mpsc::channel::<()>();
        let (entered, first_running) = mpsc::channel::<()>();
        let gate = Mutex::new(Some((gate, entered)));
        let prober = ModelProber::new(Scanner::new(OsString::new), move |_, _, _, _| {
            // Taken in its own statement, so the lock is not held while the first probe waits.
            let first = lock(&gate).take();
            match first {
                Some((gate, entered)) => {
                    entered.send(()).unwrap();
                    gate.recv().expect("the test releases the first probe");
                    ready("old")
                }
                None => ready("new"),
            }
        });
        prober.reports(&[("a", &[])]);
        first_running.recv().unwrap();

        let first = lock(&prober.threads).pop().unwrap();

        prober.rescan();
        prober.reports(&[("a", &[])]);
        prober.join_probes();
        release.send(()).unwrap();
        first.join().unwrap();
        assert_eq!(prober.reports(&[("a", &[])]), [ready("new")]);
    }

    #[test]
    fn close_stops_a_probe_whose_agent_does_not_answer() {
        // The fake agent in scenario "silent" never answers `initialize`, so only a stop
        // ends the probe before its timeout.
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-agent.mjs");
        let command = format!("node {} silent", script.display());
        let path = std::env::var_os("PATH").expect("PATH is set");
        let (started, agent_running) = mpsc::channel::<()>();
        let started = Mutex::new(started);

        // The probe's report, which `close` drops from the prober along with its entry.
        let (reported, report) = mpsc::channel::<ModelReport>();
        let reported = Mutex::new(reported);
        let prober = ModelProber::new(
            Scanner::new(move || path.clone()),
            move |c, models, p, keep| {
                let tell = |stopper: Stopper| {
                    keep(stopper);
                    lock(&started).send(()).unwrap();
                };
                let report = probe_models(c, models, p, &tell);
                lock(&reported).send(report.clone()).unwrap();

                report
            },
        );

        prober.reports(&[(&command, &[])]);
        agent_running
            .recv_timeout(PROBE_TIMEOUT)
            .expect("the agent starts");
        prober.close();
        prober.join_probes();

        let ModelReport::Failed { error } = report.recv().unwrap() else {
            panic!("a stopped probe fails");
        };

        // Stopped, it exited: not "did not answer initialize within 30 s", its timeout.
        assert_eq!(error, "the agent exited without a message");
    }
}
