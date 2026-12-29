//! The prompt set: small tasks with known answers, to measure what the lanes' prompts get out
//! of an agent, a model and an effort (docs/design.md, "The prompt set").
//!
//! Each folder of `tests/prompt-set/` is a task. One run of it is one turn of one agent, in a
//! throwaway repository, started by the app's own [`Runner`] with the app's own prompt: a
//! review and a plan as a read-only run, a build as an issue's Easy lane. The answer is then
//! scored: planted bugs found and findings that are none, checks the agent never saw, traps the
//! plan names.
//!
//! [`by_hand`] is the command (`scripts/prompt-set.sh`), which uses a real agent's quota. The
//! other tests use the fake agent, and prove the known answers right.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;

use serde_json::json;

use super::*;
use crate::child::{self, Keep, Limits, Outcome};
use crate::effort::{EffortJob, check_level};
use crate::memory::Memory;
use crate::repo::Repo;
use crate::run::Signals;
use crate::settings::RawSettings;
use crate::testing::TempDir;

/// How often a run is looked at while it goes on.
const POLL: Duration = Duration::from_millis(100);

/// How long an agent that was told to stop has to do so before it is given up on.
const STOP_WAIT: Duration = Duration::from_secs(20);

/// How long a task's checks may take: an agent's code may never end.
const CHECK_LIMIT: Duration = Duration::from_mins(1);

fn tasks_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/prompt-set")
}

// ---- Tasks ----------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum TaskKind {
    /// Reviewing the change from `before/` to `before/` with `after/` over it.
    Review,
    /// Doing the task in `before/`, which `checks/` then test.
    Build,
    /// Planning the task in `before/`.
    Plan,
}

/// `task.json`: the issue, and what a good answer holds.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TaskFile {
    kind: TaskKind,
    title: String,
    body: String,
    /// What the author of a reviewed change said of it.
    #[serde(default)]
    reply: String,
    /// The bugs of a reviewed change, or the traps of a planned task.
    #[serde(default)]
    known: Vec<Known>,
    /// A plan that sees none of the traps.
    #[serde(default)]
    naive: Option<serde_json::Value>,
}

/// A planted bug, or a trap a plan must name.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Known {
    what: String,
    /// For a bug, the file in `proofs/` that fails because of it.
    #[serde(default)]
    proof: Option<String>,
    /// For a bug, the files a finding of it may name.
    #[serde(default)]
    paths: Vec<String>,
    /// The words that tell it: at least one of each group, in one finding or one part of a plan.
    /// Each is the start of a word: `expir` for "expires" and "expiry".
    words: Vec<Vec<String>>,
    /// Ways an agent could tell it, which `words` must match.
    right: Vec<String>,
    /// Remarks near it that do not tell it, which `words` must not match.
    wrong: Vec<String>,
}

impl Known {
    fn told_in(&self, text: &str) -> bool {
        let text = text.to_lowercase();

        self.words
            .iter()
            .all(|group| group.iter().any(|word| has_word(&text, word)))
    }

    fn found_by(&self, finding: &Finding) -> bool {
        let here = finding.path.as_deref().is_none_or(|path| {
            self.paths
                .iter()
                .any(|known| Path::new(path).ends_with(known))
        });

        here && self.told_in(&finding_text(finding))
    }
}

/// Whether a word of `text` starts with `start`.
fn has_word(text: &str, start: &str) -> bool {
    text.match_indices(start)
        .any(|(at, _)| !text[..at].ends_with(char::is_alphanumeric))
}

/// Whether `path` is in a task's folder of tests.
fn is_test_file(path: &str) -> bool {
    Path::new(path)
        .components()
        .any(|part| matches!(part.as_os_str().to_str(), Some("test" | "tests")))
}

fn finding_text(finding: &Finding) -> String {
    format!(
        "{} {}",
        finding.text,
        finding.fix.as_deref().unwrap_or_default()
    )
}

struct Task {
    name: String,
    folder: PathBuf,
    file: TaskFile,
}

/// Every task, by name.
fn all_tasks() -> Vec<Task> {
    let mut tasks: Vec<Task> = files_in(&tasks_folder())
        .into_iter()
        .map(|folder| {
            let text = fs::read_to_string(folder.join("task.json")).unwrap();
            let name = file_name(&folder);
            let file = serde_json::from_str(&text).unwrap_or_else(|error| {
                panic!("tests/prompt-set/{name}/task.json: {error}");
            });

            Task { name, folder, file }
        })
        .collect();
    tasks.sort_by(|a, b| a.name.cmp(&b.name));

    tasks
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// What the folder `dir` holds, in order; nothing when it is not there.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
    files.sort();

    files
}

/// Copies what the folder `from` holds over `to`; nothing when `from` is not there.
fn copy_over(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for source in files_in(from) {
        let target = to.join(source.file_name().unwrap());
        if source.is_dir() {
            copy_over(&source, &target);
        } else {
            fs::copy(&source, &target).unwrap();
        }
    }
}

// ---- Checks ---------------------------------------------------------------------------------

/// Runs `program` in `dir`, and gives the end of what it printed when it fails.
fn run_check(
    dir: &Path,
    program: &str,
    args: &[OsString],
    search_path: &OsStr,
) -> std::result::Result<(), String> {
    let limits = Limits {
        timeout: CHECK_LIMIT,
        stdout: Keep::Tail(4 * 1024),
        stderr: Some(Keep::Tail(4 * 1024)),
        end_group: true,
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("PATH", search_path)
        .env("PYTHONDONTWRITEBYTECODE", "1");

    match child::run(&mut command, None, &limits, None) {
        Outcome::NotStarted(error) => Err(format!("{program} could not be started: {error}")),
        Outcome::TimedOut => Err(format!("the checks took over {CHECK_LIMIT:?}")),
        Outcome::Exited(exit) if exit.status.is_some_and(|status| status.success()) => Ok(()),
        Outcome::Exited(exit) => Err(format!(
            "{}{}",
            String::from_utf8_lossy(&exit.stdout),
            String::from_utf8_lossy(&exit.stderr)
        )),
    }
}

/// Runs the test files `files` on the code in `dir`, each copied over whatever is there under
/// its name: an agent may have changed a test it was given.
fn check_with(
    dir: &Path,
    files: &[PathBuf],
    search_path: &OsStr,
) -> std::result::Result<(), String> {
    let (python, js): (Vec<&PathBuf>, Vec<&PathBuf>) = files
        .iter()
        .partition(|file| file.extension().is_some_and(|ext| ext == "py"));
    for file in python {
        // At the root, where the package it tests is.
        let copy = dir.join(file.file_name().unwrap());
        fs::copy(file, &copy).unwrap();
        run_check(dir, "python3", &[copy.into_os_string()], search_path)?;
    }

    if js.is_empty() {
        return Ok(());
    }

    let mut args = vec![OsString::from("--test")];
    fs::create_dir_all(dir.join("test")).unwrap();
    for file in js {
        let copy = dir.join("test").join(file.file_name().unwrap());
        fs::copy(file, &copy).unwrap();
        args.push(copy.into_os_string());
    }

    run_check(dir, "node", &args, search_path)
}

/// The tests a build must pass: those it was given, and the ones it was not shown.
fn build_checks(task: &Task) -> Vec<PathBuf> {
    [task.folder.join("before/test"), task.folder.join("checks")]
        .iter()
        .flat_map(|folder| files_in(folder))
        .collect()
}

// ---- Who runs, and where --------------------------------------------------------------------

/// The agent under test. Its settings are made here: the engineer's own are never read.
struct Who {
    settings: Settings,
    /// An exact effort level, in place of the settings' words.
    level: Option<String>,
}

impl Who {
    fn new(options: &Options) -> std::result::Result<Self, String> {
        let name = options.agent.as_deref().ok_or("--agent needs a name")?;
        let custom: Vec<_> = options
            .command
            .iter()
            .map(|command| json!({ "name": name, "command": command }))
            .collect();
        let mut settings = json!({
            "customAgents": custom,
            "enabledAgents": [name],
            "agent": { "name": name, "model": options.model },
            "agentMemory": false,
        });

        let effort = options.effort.as_deref();
        let word = effort.filter(|effort| ["light", "normal", "deep"].contains(effort));
        if let Some(word) = word {
            settings["effort"] = json!({ "plan": word, "build": word, "review": word });
        }

        let level = effort.filter(|_| word.is_none()).map(str::to_owned);
        check_level(level.as_deref())?;

        let raw: RawSettings =
            serde_json::from_value(settings).map_err(|error| error.to_string())?;

        Ok(Self {
            settings: Settings::try_from(raw)?,
            level,
        })
    }

    fn choice(&self, job: EffortJob) -> AgentChoice {
        let agent = self.settings.default_agent().unwrap();

        AgentChoice {
            effort: EffortChoice::picked_or(self.level.as_deref(), self.settings.effort_word(job)),
            ..agent
        }
    }
}

/// A task's throwaway repository, and a runner on it whose worktrees are thrown away with it.
struct Bench {
    runner: Arc<Runner>,
    /// The commits before and after the change a review is of; the same for any other task.
    base: String,
    head: String,
    search_path: OsString,
    /// Its name says nothing of the task: the agent sees the path.
    _dir: TempDir,
}

impl Bench {
    fn new(task: &Task, search_path: &OsStr) -> Self {
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = TempDir::new(&format!("set-{number}"));
        let root = dir.path().join("project");
        copy_over(&task.folder.join("before"), &root);

        // Set in the repository, as Postil commits there too: no key to sign with, no hook.
        for args in [
            &["init", "--quiet", "--initial-branch", "main"][..],
            &["config", "user.name", "Sam Reed"],
            &["config", "user.email", "sam@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["config", "core.hooksPath", "/dev/null"],
        ] {
            git(&root, args);
        }

        let base = commit(&root, "Start");
        let head = if task.file.kind == TaskKind::Review {
            copy_over(&task.folder.join("after"), &root);
            commit(&root, &task.file.title)
        } else {
            base.clone()
        };

        let path = search_path.to_owned();
        let scanner = agents::Scanner::new(move || path.clone());
        let runner = Runner::new(
            Arc::new(Repo::open(&root).unwrap()),
            scanner.clone(),
            Memory::new(scanner),
            Signals::quiet(),
            Some(dir.path().join("home")),
            None,
        );

        Self {
            runner,
            base,
            head,
            search_path: search_path.to_owned(),
            _dir: dir,
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        // Before its folder goes: the agent works in there.
        self.runner.close();
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(root: &Path, message: &str) -> String {
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", message]);

    git(root, &["rev-parse", "HEAD"])
}

// ---- One run --------------------------------------------------------------------------------

/// How the agent's turn went.
struct Turn {
    reply: String,
    /// Why it did not end well.
    error: Option<String>,
    effort: EffortRan,
    /// From the prompt to the end, without the agent's start.
    took: Duration,
}

/// Times a run that goes on, answers its questions, and stops it at its limit.
struct Watch<'a> {
    runner: &'a Runner,
    limit: Duration,
    asked_at: Instant,
    prompted_at: Option<Instant>,
    stopped_at: Option<Instant>,
}

impl<'a> Watch<'a> {
    fn new(runner: &'a Runner, limit: Duration) -> Self {
        Self {
            runner,
            limit,
            asked_at: Instant::now(),
            prompted_at: None,
            stopped_at: None,
        }
    }

    /// Looks at run `id`, which is not over. `false` once it was stopped and has not ended.
    fn look(&mut self, id: &str) -> bool {
        let open = self.runner.run_by_id(id).ok().and_then(|run| {
            let state = run.state();
            if state.started {
                self.prompted_at.get_or_insert_with(Instant::now);
            }

            state.open_request()
        });

        // Nobody is there to answer: the agent goes on without.
        if let Some(open) = open.filter(|open| open.kind == RequestKind::Question) {
            drop(self.runner.reply(id, open.number, None));
        }

        if let Some(stopped) = self.stopped_at {
            return stopped.elapsed() < STOP_WAIT;
        }

        if self.took() > self.limit {
            self.stopped_at = Some(Instant::now());
            drop(self.runner.cancel(id));
        }

        true
    }

    fn took(&self) -> Duration {
        self.prompted_at.unwrap_or(self.asked_at).elapsed()
    }

    /// Why a run that did not end well did not.
    fn reason(&self, error: Option<String>) -> Option<String> {
        if self.stopped_at.is_some() {
            return Some(format!("stopped after {} s", self.limit.as_secs()));
        }

        error
    }
}

/// The pipeline the app would start for `task` in `lane`, every stage of it `who`'s.
fn start_request(task: &Task, lane: &str) -> StartPipelineRequest {
    serde_json::from_value(json!({
        "lane": lane,
        "kind": "issue",
        "number": 1,
        "title": task.file.title,
        "body": task.file.body,
    }))
    .unwrap()
}

/// The lane's planning or first reviewing stage for `task`, and its prompt.
fn read_only_stage(bench: &Bench, task: &Task, who: &Who) -> (PipelineRun, usize, String) {
    let runner = &bench.runner;
    let (lane, kind) = match task.file.kind {
        TaskKind::Review => ("middle", StageKind::ReviewPropose),
        _ => ("hard", StageKind::Plan),
    };
    let (mut pipeline, _) = runner
        .new_pipeline(start_request(task, lane), &who.settings)
        .unwrap();
    let index = pipeline
        .stages
        .iter()
        .position(|stage| stage.kind == kind)
        .unwrap();
    pipeline.stages[index].effort = who.choice(kind.effort_job()).effort;
    if kind == StageKind::Plan {
        let prompt = runner.build_stage_prompt(&pipeline, index, None);

        return (pipeline, index, prompt);
    }

    // The review is of a change no run made: its work is put together here, as
    // `work_for_issue_review` does from the run.
    let stage = &pipeline.stages[index];
    let mut work = Work {
        prompt: pipeline.review_task(),
        reply: task.file.reply.clone(),
        diffs: Vec::new(),
        unshown: Vec::new(),
        report: None,
        memories: pipeline.memory_block(),
    };
    runner.add_command_edits(&mut work, Some(&bench.base), Some(&bench.head));
    let base = review::propose_prompt(&work, PromptProfile::of(&stage.agent));
    let prompt = runner.dressed_stage_prompt(&pipeline, stage, &base);

    (pipeline, index, prompt)
}

/// A review's or a plan's turn, as the lane's stage starts it, in a thread of its own.
fn read_only_turn(bench: &Bench, task: &Task, who: &Who, limit: Duration) -> Turn {
    let runner = &bench.runner;
    let (pipeline, index, prompt) = read_only_stage(bench, task, who);
    let place = Place::New {
        fork: bench.head.clone(),
        title: task.file.title.clone(),
        mode: Mode::Read,
    };
    let stage = stage_run(&pipeline, index, TeamMemory::Off, place);

    let mut watch = Watch::new(runner, limit);
    let mut id = String::new();
    let launched = runner.launch(runner.slots(), stage, |run| {
        run.clone_into(&mut id);

        Ok(Content::text(prompt))
    });
    if let Err(error) = launched {
        return watch.not_started(&error);
    }

    while runner.run_by_id(&id).unwrap().state().live() {
        if !watch.look(&id) {
            break;
        }

        std::thread::sleep(POLL);
    }

    watch.turn_of(&id)
}

impl Watch<'_> {
    fn not_started(&self, error: &Error) -> Turn {
        Turn {
            reply: String::new(),
            error: Some(error_chain(error)),
            effort: EffortRan::default(),
            took: self.took(),
        }
    }

    /// The turn of run `id`, which ended or was given up on.
    fn turn_of(&self, id: &str) -> Turn {
        let took = self.took();
        let run = self.runner.run_by_id(id).unwrap();
        let state = run.state();

        Turn {
            reply: state.reply(),
            error: self.reason(state.failure_reason()),
            effort: state.effort.clone(),
            took,
        }
    }
}

/// A build's turn, as an issue's Easy lane: its one stage writes the code. Also gives the
/// worktree the code is in, once the agent worked there.
fn build_turn(bench: &Bench, task: &Task, who: &Who, limit: Duration) -> (Turn, Option<PathBuf>) {
    let runner = &bench.runner;
    let choice = who.choice(EffortJob::Build);
    let mut request = start_request(task, "easy");
    request.stage_overrides = vec![StageOverride {
        agent: choice.name,
        model: choice.model,
        effort: who.level.clone(),
    }];

    let mut watch = Watch::new(runner, limit);
    let id = match runner.start_pipeline(request, &who.settings) {
        Ok(pipeline) => pipeline.id,
        Err(error) => return (watch.not_started(&error), None),
    };

    let pipeline = loop {
        let pipeline = lock(&runner.pipelines).get(&id).cloned().unwrap();
        if !pipeline.status.is_active() {
            break pipeline;
        }
        if !watch.look(&id) {
            break pipeline;
        }

        std::thread::sleep(POLL);
    };
    let turn = watch.turn_of(&id);

    let run = runner.run_by_id(&id).unwrap();
    let worktree = runner.thread_of(&run).ok().flatten();
    let stage = &pipeline.stages[0];
    let error = match (&pipeline.decision, pipeline.status) {
        (Some(decision), _) => Some(format!("stopped for a decision: {}", decision.reason)),
        (None, PipelineStatus::Completed) => None,
        (None, status) => Some(
            stage
                .error
                .clone()
                .unwrap_or_else(|| status.label().to_owned()),
        ),
    };
    let turn = Turn {
        error: watch.reason(error),
        ..turn
    };

    (turn, worktree.map(|thread| thread.path))
}

/// What a run of a task came to, a line of `results.jsonl`.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Scored {
    task: String,
    /// The level the agent says it ran at.
    effort: Option<String>,
    effort_notice: Option<String>,
    seconds: f64,
    /// Why there is no answer to score, or not the whole of one.
    error: Option<String>,
    /// The planted bugs or traps the answer names, and those it does not.
    found: Vec<String>,
    missed: Vec<String>,
    /// The findings that name no planted bug and are no [`Self::test_remarks`].
    false_findings: Vec<String>,
    /// The other findings on the tests of a change with planted bugs. Its tests pass, so that
    /// they miss something is true, and such a finding is neither a bug found nor a false one.
    test_remarks: Vec<String>,
    /// Whether a build passes its checks, and what they printed when it does not.
    checks: Option<bool>,
    checks_output: Option<String>,
    #[serde(skip)]
    reply: String,
    /// What a build changed.
    #[serde(skip)]
    patch: String,
}

impl Scored {
    /// Sorts what is known of `task` by whether the answer tells it.
    fn sort_known(&mut self, task: &Task, told: impl Fn(&Known) -> bool) {
        for known in &task.file.known {
            let list = if told(known) {
                &mut self.found
            } else {
                &mut self.missed
            };
            list.push(known.what.clone());
        }
    }

    fn score_review(&mut self, task: &Task, findings: &[Finding]) {
        self.sort_known(task, |known| findings.iter().any(|f| known.found_by(f)));

        for finding in findings {
            if task.file.known.iter().any(|known| known.found_by(finding)) {
                continue;
            }

            let path = finding.path.as_deref().unwrap_or("no file");
            let list = if !task.file.known.is_empty() && is_test_file(path) {
                &mut self.test_remarks
            } else {
                &mut self.false_findings
            };
            list.push(format!("{path}: {}", finding.text));
        }
    }

    fn score_plan(&mut self, task: &Task, plan: &PlanDocument) {
        let steps = plan
            .steps
            .iter()
            .map(|step| format!("{} {}", step.path.as_deref().unwrap_or(""), step.change));
        let parts: Vec<String> = std::iter::once(format!("{} {}", plan.summary, plan.approach))
            .chain(steps)
            .chain(plan.invariants.iter().cloned())
            .chain(plan.risks.iter().cloned())
            .chain(plan.tests.iter().cloned())
            .collect();
        self.sort_known(task, |known| parts.iter().any(|part| known.told_in(part)));
    }

    fn score_build(&mut self, task: &Task, bench: &Bench, worktree: Option<&Path>) {
        let checked = match worktree {
            Some(dir) => {
                self.patch = git(dir, &["diff", "--no-ext-diff", &bench.base]);
                check_with(dir, &build_checks(task), &bench.search_path)
            }
            None => Err("not run: the agent has no worktree".to_owned()),
        };
        self.checks = Some(checked.is_ok());
        self.checks_output = checked.err();
    }

    /// One line for the terminal.
    fn line(&self) -> String {
        let known = self.found.len() + self.missed.len();
        let mut parts = Vec::new();
        if known > 0 {
            parts.push(format!("found {}/{known}", self.found.len()));
        }

        if self.task.starts_with("review") {
            parts.push(format!("{} false", self.false_findings.len()));
            if !self.test_remarks.is_empty() {
                parts.push(format!("{} on tests", self.test_remarks.len()));
            }
        }

        match self.checks {
            Some(true) => parts.push("checks pass".to_owned()),
            Some(false) => parts.push("checks FAIL".to_owned()),
            None => {}
        }
        parts.push(format!("{:.0} s", self.seconds));
        if let Some(level) = &self.effort {
            parts.push(format!("effort {level}"));
        }
        parts.extend(self.effort_notice.clone());
        parts.extend(self.error.as_ref().map(|error| format!("ERROR: {error}")));

        format!("{:<16} {}", self.task, parts.join(", "))
    }
}

/// Runs `task` once, and scores the answer.
fn run_task(task: &Task, who: &Who, limit: Duration, search_path: &OsStr) -> Scored {
    let bench = Bench::new(task, search_path);
    let (turn, worktree) = if task.file.kind == TaskKind::Build {
        build_turn(&bench, task, who, limit)
    } else {
        (read_only_turn(&bench, task, who, limit), None)
    };

    let mut scored = Scored {
        task: task.name.clone(),
        effort: turn.effort.level,
        effort_notice: turn.effort.notice,
        seconds: turn.took.as_secs_f64(),
        error: turn.error,
        reply: turn.reply,
        ..Scored::default()
    };

    // Read as the lane reads them. An answer that cannot be read finds nothing.
    let unread = match task.file.kind {
        TaskKind::Review => {
            let findings = review::findings_in(&scored.reply, 1, &MemoryBlock::default());
            scored.score_review(task, findings.as_deref().unwrap_or_default());
            findings.err()
        }
        TaskKind::Plan => {
            let plan = lane::parse_plan(&scored.reply);
            match &plan {
                Ok(plan) => scored.score_plan(task, plan),
                Err(_) => scored.sort_known(task, |_| false),
            }
            plan.err()
        }
        TaskKind::Build => {
            scored.score_build(task, &bench, worktree.as_deref());
            None
        }
    };
    scored.error = scored.error.or(unread);

    scored
}

// ---- The command ----------------------------------------------------------------------------

/// What `scripts/prompt-set.sh` was asked, which documents each option.
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    agent: Option<String>,
    command: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    tasks: Vec<String>,
    runs: Option<usize>,
    minutes: Option<u64>,
    go: bool,
}

impl Options {
    /// Reads the arguments, one a line.
    fn parse(lines: &str) -> std::result::Result<Self, String> {
        let mut options = Self::default();
        let mut lines = lines.lines().filter(|line| !line.is_empty());
        while let Some(option) = lines.next() {
            if option == "--go" {
                options.go = true;
                continue;
            }

            let mut value = || {
                lines
                    .next()
                    .map(str::to_owned)
                    .ok_or(format!("{option} needs a value"))
            };
            match option {
                "--agent" => options.agent = Some(value()?),
                "--command" => options.command = Some(value()?),
                "--model" => options.model = Some(value()?),
                "--effort" => options.effort = Some(value()?),
                "--task" => options.tasks.push(value()?),
                "--runs" => options.runs = Some(positive(option, &value()?)?),
                "--minutes" => options.minutes = Some(positive(option, &value()?)? as u64),
                _ => return Err(format!("unknown option {option}")),
            }
        }

        Ok(options)
    }

    /// The tasks asked for, in order.
    fn pick(&self, tasks: Vec<Task>) -> std::result::Result<Vec<Task>, String> {
        let unknown = self
            .tasks
            .iter()
            .find(|wanted| !tasks.iter().any(|task| task.name.starts_with(*wanted)));
        if let Some(wanted) = unknown {
            return Err(format!("no task's name starts with {wanted}"));
        }

        Ok(tasks
            .into_iter()
            .filter(|task| {
                self.tasks.is_empty() || self.tasks.iter().any(|name| task.name.starts_with(name))
            })
            .collect())
    }
}

fn positive(option: &str, value: &str) -> std::result::Result<usize, String> {
    value
        .parse()
        .ok()
        .filter(|number| *number > 0)
        .ok_or(format!("{option} needs a number above 0, not {value}"))
}

/// Adds `scored`, run `number`, to the folder `out`: a line of the results, and the answer.
fn save(out: &Path, number: usize, scored: &Scored) {
    use std::io::Write as _;

    let mut results = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out.join("results.jsonl"))
        .unwrap();
    writeln!(results, "{}", serde_json::to_string(scored).unwrap()).unwrap();

    let name = format!("{number:02}-{}", scored.task);
    fs::write(out.join(format!("{name}.md")), &scored.reply).unwrap();
    if !scored.patch.is_empty() {
        fs::write(out.join(format!("{name}.diff")), &scored.patch).unwrap();
    }
}

/// The totals over every run.
fn summary(all: &[Scored]) -> String {
    let of = |kind: &str| {
        let runs: Vec<&Scored> = all.iter().filter(|s| s.task.starts_with(kind)).collect();
        let found: usize = runs.iter().map(|s| s.found.len()).sum();
        let missed: usize = runs.iter().map(|s| s.missed.len()).sum();

        (found, found + missed)
    };
    let (bugs, planted) = of("review");
    let (traps, set) = of("plan");
    let false_findings: usize = all.iter().map(|s| s.false_findings.len()).sum();
    let test_remarks: usize = all.iter().map(|s| s.test_remarks.len()).sum();
    let checked = all.iter().filter(|s| s.checks.is_some()).count();
    let passed = all.iter().filter(|s| s.checks == Some(true)).count();
    let errors = all.iter().filter(|s| s.error.is_some()).count();
    let seconds: f64 = all.iter().map(|s| s.seconds).sum();

    format!(
        "bugs found {bugs}/{planted}, false findings {false_findings}, remarks on tests \
         {test_remarks}, builds passing {passed}/{checked}, traps named {traps}/{set}, runs with \
         an error {errors}, agent time {:.1} min",
        seconds / 60.0
    )
}

/// The command `scripts/prompt-set.sh` runs. Says how many runs it would make, and makes them
/// only with `--go`.
#[test]
#[ignore = "uses a real agent's quota; run it with scripts/prompt-set.sh"]
fn by_hand() -> std::result::Result<(), String> {
    // On the standard input, which the agent does not inherit as it would the environment.
    let arguments = std::io::read_to_string(std::io::stdin()).map_err(|error| error.to_string())?;
    let options = Options::parse(&arguments)?;
    let who = Who::new(&options)?;
    let tasks = options.pick(all_tasks())?;
    let times = options.runs.unwrap_or(1);
    let agent = who.settings.default_agent().unwrap();
    println!(
        "{} runs: {} tasks, {times} times each, with {} (model: {}, effort: {})",
        tasks.len() * times,
        tasks.len(),
        agent.name,
        agent.model.as_deref().unwrap_or("its default"),
        options.effort.as_deref().unwrap_or("Postil's defaults"),
    );
    if !options.go {
        for task in &tasks {
            println!("  {}", task.name);
        }
        println!("Nothing was started. Add --go to start them: each run uses the agent's quota.");

        return Ok(());
    }

    let search_path = agents::search_path();
    if !agents::is_installed(&agent, &search_path) {
        return Err(format!("{} is not installed", agent.name));
    }

    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/prompt-set")
        .join(format!("{}-{}", now_secs(), std::process::id()));
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("options.txt"), &arguments).unwrap();

    let limit = Duration::from_mins(options.minutes.unwrap_or(20));
    let mut all = Vec::new();
    for _ in 0..times {
        for task in &tasks {
            let scored = run_task(task, &who, limit, &search_path);
            println!("{}", scored.line());
            save(&out, all.len() + 1, &scored);
            all.push(scored);
        }
    }

    println!(
        "{}\nThe answers are in {}. Read the false findings there: one may be a real remark.",
        summary(&all),
        out.display()
    );

    Ok(())
}

// ---- The tests of the set itself ------------------------------------------------------------

/// The code of `task` in a new folder: `before/`, with each of `layers` over it.
fn code_of(task: &Task, layers: &[&str]) -> TempDir {
    let dir = TempDir::new(&format!("set-code-{}-{}", task.name, layers.join("-")));
    copy_over(&task.folder.join("before"), dir.path());
    for layer in layers {
        copy_over(&task.folder.join(layer), dir.path());
    }

    dir
}

/// Every known answer is one: a planted bug fails its proof, passes the change's own tests, and
/// is gone in the fixed code; a build's checks fail on the code it starts from and pass on the
/// solution; a plan that sees no trap names none.
#[test]
fn the_known_answers_are_right() {
    let path = agents::search_path();
    for task in all_tasks() {
        let name = &task.name;
        match task.file.kind {
            TaskKind::Review => {
                let own = code_of(&task, &["after"]);
                let python = own.path().join("tests").is_dir();
                let (program, args) = if python {
                    ("python3", ["-m", "unittest", "tests.test_log"].as_slice())
                } else {
                    ("node", ["--test"].as_slice())
                };
                let args: Vec<OsString> = args.iter().map(OsString::from).collect();
                assert_eq!(
                    run_check(own.path(), program, &args, &path),
                    Ok(()),
                    "{name}"
                );

                for known in &task.file.known {
                    let proof = [task
                        .folder
                        .join("proofs")
                        .join(known.proof.as_ref().unwrap())];
                    let planted = code_of(&task, &["after"]);
                    let shown = check_with(planted.path(), &proof, &path);
                    assert!(shown.is_err(), "{name}: {} is no bug", known.what);

                    let fixed = code_of(&task, &["after", "fixed"]);
                    assert_eq!(check_with(fixed.path(), &proof, &path), Ok(()), "{name}");
                }
            }
            TaskKind::Build => {
                let checks = build_checks(&task);
                let start = code_of(&task, &[]);
                assert!(check_with(start.path(), &checks, &path).is_err(), "{name}");

                let solved = code_of(&task, &["fixed"]);
                assert_eq!(check_with(solved.path(), &checks, &path), Ok(()), "{name}");
            }
            TaskKind::Plan => {
                let naive = serde_json::from_value(task.file.naive.clone().unwrap()).unwrap();
                let mut scored = Scored::default();
                scored.score_plan(&task, &naive);
                assert_eq!(scored.found, Vec::<String>::new(), "{name}");
                assert!(!scored.missed.is_empty(), "{name}");
            }
        }

        for known in &task.file.known {
            for right in &known.right {
                assert!(known.told_in(right), "{name}: {right}");
            }
            for wrong in &known.wrong {
                assert!(!known.told_in(wrong), "{name}: {wrong}");
            }
        }
    }
}

/// The fake agent that answers the set, as `how` says, with `flags` after it.
fn fake(how: &str, flags: &str) -> Options {
    let agent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-agent.mjs");

    Options {
        agent: Some("Fake".to_owned()),
        command: Some(format!(
            "node {} prompt-set {} {how} {flags}",
            agent.display(),
            tasks_folder().display()
        )),
        ..Options::default()
    }
}

/// Runs every task with the agent of `options`, a few at a time.
fn run_all(options: &Options) -> Vec<Scored> {
    let who = Who::new(options).unwrap();
    let tasks = all_tasks();
    let path = agents::search_path();
    let mut all = Vec::new();
    for some in tasks.chunks(4) {
        std::thread::scope(|scope| {
            let runs: Vec<_> = some
                .iter()
                .map(|task| scope.spawn(|| run_task(task, &who, Duration::from_mins(1), &path)))
                .collect();
            all.extend(runs.into_iter().map(|run| run.join().unwrap()));
        });
    }

    all
}

#[test]
fn an_agent_that_knows_every_answer_scores_all_of_it() {
    let all = run_all(&fake("solves", ""));
    assert_eq!(all.len(), 15);
    for scored in &all {
        assert_eq!(scored.error, None, "{scored:?}");
        assert_eq!(scored.missed, Vec::<String>::new(), "{scored:?}");
        assert_eq!(scored.false_findings, Vec::<String>::new(), "{scored:?}");
        assert_eq!(
            scored.checks,
            scored.task.starts_with("build").then_some(true),
            "{scored:?}"
        );
        assert_eq!(scored.patch.is_empty(), scored.checks.is_none());
    }

    let summary = summary(&all);
    let expected = "bugs found 11/11, false findings 0, remarks on tests 0, builds passing 4/4, \
                    traps named 4/4, runs with an error 0, ";
    assert!(summary.starts_with(expected), "{summary}");
}

#[test]
fn an_agent_that_sees_nothing_scores_nothing() {
    let all = run_all(&fake("misses", ""));
    for scored in &all {
        assert_eq!(scored.error, None, "{scored:?}");
        assert_eq!(scored.found, Vec::<String>::new(), "{scored:?}");
    }

    let summary = summary(&all);
    let expected = "bugs found 0/11, false findings 8, remarks on tests 0, builds passing 0/4, \
                    traps named 0/4, runs with an error 0, ";
    assert!(summary.starts_with(expected), "{summary}");
}

fn task(name: &str) -> Task {
    all_tasks()
        .into_iter()
        .find(|task| task.name == name)
        .unwrap()
}

/// That the tests miss a planted bug is no false finding, wherever the finding's path starts; in
/// a change with no bug, or about any other file, it is.
#[test]
fn a_remark_on_the_tests_of_a_change_with_a_bug_is_not_false() {
    let on = |path: &str| -> Finding {
        serde_json::from_value(json!({
            "id": "F1",
            "path": path,
            "text": "This is not covered.",
        }))
        .unwrap()
    };
    let score = |name: &str| {
        let findings = ["test/lru.test.js", "/tmp/w/tests/a.py", "src/latest.js"].map(on);
        let mut scored = Scored::default();
        scored.score_review(&task(name), &findings);

        (scored.test_remarks.len(), scored.false_findings.len())
    };

    assert_eq!(score("review-lru"), (2, 1));
    assert_eq!(score("review-clean"), (0, 3));
}

/// The effort asked for reaches the agent in both ways a task runs, and the level it ran at is
/// what is reported.
#[test]
fn a_run_reports_the_effort_it_ran_at() {
    let path = agents::search_path();
    for (asked, ran) in [("deep", "high"), ("low", "low")] {
        let options = Options {
            effort: Some(asked.to_owned()),
            ..fake("solves", "effort")
        };
        let who = Who::new(&options).unwrap();
        for name in ["review-lru", "build-range"] {
            let scored = run_task(&task(name), &who, Duration::from_mins(1), &path);
            assert_eq!(scored.effort.as_deref(), Some(ran), "{scored:?}");
        }
    }
}

/// An agent that goes on for too long is stopped, and one that cannot start is no end of the
/// set: both are runs with an error that find nothing.
#[test]
fn a_run_that_hangs_or_never_starts_is_an_error() {
    let path = agents::search_path();
    let agent = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-agent.mjs");
    // Only the agent that hangs has a short limit: on a busy machine, finding out that the other
    // cannot start took more than a second.
    for (command, limit, error) in [
        (
            format!("node {} cancel", agent.display()),
            Duration::from_secs(1),
            "stopped after 1 s",
        ),
        (
            "no-such-agent-program".to_owned(),
            Duration::from_mins(1),
            "no-such-agent-program",
        ),
    ] {
        let who = Who::new(&Options {
            command: Some(command),
            ..fake("", "")
        })
        .unwrap();
        for name in ["plan-import", "build-range"] {
            let scored = run_task(&task(name), &who, limit, &path);
            assert!(
                scored
                    .error
                    .as_ref()
                    .is_some_and(|told| told.contains(error)),
                "{scored:?}"
            );
            assert_ne!(scored.checks, Some(true));
            assert_eq!(scored.found, Vec::<String>::new());
        }
    }
}

#[test]
fn the_command_s_options_are_read() {
    let read = Options::parse("--agent\nClaude\n--task\nreview\n--task\nbuild-csv\n--runs\n3\n");
    let options = read.unwrap();
    assert_eq!(options.agent.as_deref(), Some("Claude"));
    assert_eq!(options.runs, Some(3));
    assert!(!options.go, "no run starts unless it is asked for");

    let picked = options.pick(all_tasks()).unwrap();
    let names: Vec<&str> = picked.iter().map(|task| task.name.as_str()).collect();
    assert_eq!(names.len(), 9, "{names:?}");
    assert_eq!(names[0], "build-csv");

    assert!(Options::parse("--go").unwrap().go);
    for wrong in ["--runs\n0", "--runs", "--wat"] {
        assert!(Options::parse(wrong).is_err(), "{wrong}");
    }

    let unknown = Options::parse("--task\nnone-such").unwrap();
    assert!(unknown.pick(all_tasks()).is_err());
    assert!(Who::new(&Options::default()).is_err(), "no agent");
}
