//! What keeps a pipeline from going on with nobody watching it: how long one of its stages may run,
//! the quota Autopilot checks before each, and what the engineer is told when it stops for them.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::panics;
use crate::run::log::Run;
use crate::run::pipeline::{
    PipelineRun, PipelineStageRecord, PipelineStatus, StageStatus, wait_words,
};
use crate::run::{FORCE_AFTER, OpenRequest, RequestKind, RequestState, RunRequest, Runner};
use crate::sync::lock;

/// How long a pipeline's stage may run ([`Runner::watch_stage`]). The time its agent waits for the
/// engineer's answer counts for neither: that wait has a limit of its own
/// ([`super::pipeline::ANSWER_WAIT`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct StageLimits {
    /// With nothing heard from its agent. Long enough for a build or a test run that prints
    /// nothing until it ends.
    pub(crate) idle: Duration,
    /// In all.
    pub(crate) total: Duration,
}

impl StageLimits {
    pub(crate) const DEFAULT: Self = Self {
        idle: Duration::from_mins(30),
        total: Duration::from_hours(3),
    };

    /// How often a stage's time is looked at.
    fn step(self) -> Duration {
        (self.idle.min(self.total) / 4).min(Duration::from_secs(15))
    }

    /// Why a stage that `ran` this long, the last `quiet` of it with nothing heard, is stopped;
    /// `None` while it may go on.
    fn exceeded(self, ran: Duration, quiet: Duration) -> Option<String> {
        let what = if quiet >= self.idle {
            format!("its agent did nothing for {}", wait_words(self.idle))
        } else if ran >= self.total {
            format!(
                "it ran for {}, the most a stage may",
                wait_words(self.total)
            )
        } else {
            return None;
        };

        Some(format!("stopped: {what}. Retry runs it again"))
    }
}

/// The number, in the request callback, of what a pipeline itself waits for: no agent's request has
/// it.
const PIPELINE_WAITS: usize = usize::MAX;

impl RunRequest {
    /// Whether it is what a pipeline itself waits for, or stopped with, and no agent's request.
    pub(crate) fn is_pipeline_s(&self) -> bool {
        self.request.number == PIPELINE_WAITS
    }
}

/// The gates and decisions that wait in `pipelines`, as read when the project opens: told of before
/// it last closed, they are told of as closed once settled ([`Runner::close_settled_waits`]).
pub(super) fn waits_in(pipelines: &HashMap<String, PipelineRun>) -> HashMap<String, RunRequest> {
    let waits = pipelines.iter().filter_map(|(id, pipeline)| {
        let wait = stopped_for_the_engineer(pipeline)?;
        (wait.state != RequestState::Failed).then(|| (id.clone(), wait))
    });

    waits.collect()
}

/// Whether the engineer is told that a turn left its pipeline at `status`, given whether they
/// `stopped` that turn. It may end before the Stop has marked the pipeline, which then failed by
/// their own doing; a plan or a question it ended with all the same waits for them.
pub(super) fn is_news(status: PipelineStatus, stopped: bool) -> bool {
    !(stopped && status == PipelineStatus::Failed)
}

/// What the engineer is told of `pipeline`, which stopped for them: that a stage failed, or that
/// its plan or a decision waits. `None` for one that did not.
fn stopped_for_the_engineer(pipeline: &PipelineRun) -> Option<RunRequest> {
    let failed = |stage: &&PipelineStageRecord| stage.status == StageStatus::Failed;
    let stage = pipeline
        .stages
        .iter()
        .find(failed)
        .or_else(|| pipeline.stages.get(pipeline.current_stage))?;

    let (state, title) = match pipeline.status {
        PipelineStatus::Failed => {
            let why = stage.error.as_deref().unwrap_or("it did not say why");
            let first = why.lines().next().unwrap_or(why);
            (RequestState::Failed, format!("{}: {first}", stage.label))
        }
        PipelineStatus::AwaitingGate => (RequestState::Gate, pipeline.title.clone()),
        PipelineStatus::NeedsDecision => {
            let decision = pipeline.decision.as_ref();
            let asked = decision.map(|asked| asked.questions.first().unwrap_or(&asked.reason));
            let title = asked.unwrap_or(&pipeline.title).clone();
            (RequestState::Decision, title)
        }
        _ => return None,
    };

    Some(RunRequest {
        run_id: stage.run_id.as_ref().unwrap_or(&pipeline.id).clone(),
        request: OpenRequest {
            number: PIPELINE_WAITS,
            kind: RequestKind::Question,
            title,
        },
        item: Some(pipeline.item()),
        state,
    })
}

impl Runner {
    /// Watches the time of run `run`, when it is the stage the pipeline of thread `thread_id` is
    /// on, and stops it past [`StageLimits`]: the pipeline fails there, saying why, and Retry runs
    /// the stage again. A run of the engineer's own is theirs to stop. The clock stands still while
    /// the computer sleeps.
    pub(super) fn watch_stage(self: &Arc<Self>, thread_id: &str, run: &Arc<Run>) {
        let run_id = run.state().header.id.clone();
        if !self.is_running_stage(thread_id, &run_id) {
            return;
        }

        let limits = *lock(&self.stage_limits);
        let (runner, run) = (Arc::downgrade(self), Arc::downgrade(run));
        let thread = thread_id.to_owned();
        let watch = move || {
            let mut ran = Duration::ZERO;
            let mut looked = Instant::now();
            let mut quiet_from = looked;
            loop {
                thread::sleep(limits.step());
                let (Some(runner), Some(run)) = (runner.upgrade(), run.upgrade()) else {
                    return;
                };
                if !runner.is_running_stage(&thread, &run_id) {
                    return;
                }

                let (live, asks, heard) = {
                    let state = run.state();
                    (state.live(), state.open_request().is_some(), state.heard_at)
                };
                if !live {
                    return;
                }

                let now = Instant::now();
                let since = now.duration_since(looked);
                looked = now;
                if asks {
                    quiet_from = now;
                    continue;
                }

                ran += since;
                quiet_from = quiet_from.max(heard);
                let quiet = now.saturating_duration_since(quiet_from);
                let Some(why) = limits.exceeded(ran, quiet) else {
                    continue;
                };

                if runner.stop_stage(&thread, &run_id, why) {
                    runner.tell_where_it_stopped(&thread);
                    let weak = Arc::downgrade(&runner);
                    drop(runner);
                    force_stop(&weak, &run_id);
                }

                return;
            }
        };

        // No thread: the stage has no limit, as before there was one.
        drop(
            thread::Builder::new()
                .name("stage-limit".to_owned())
                .spawn(watch),
        );
    }

    /// Fails the stage of thread `thread_id`'s pipeline that run `run_id` is, saying `why`, and
    /// stops the run as a Stop does. Returns whether the pipeline was still on that stage.
    pub(super) fn stop_stage(&self, thread_id: &str, run_id: &str, why: String) -> bool {
        {
            let mut map = lock(&self.pipelines);
            let Some(pipeline) = map.get_mut(thread_id) else {
                return false;
            };
            if pipeline.status != PipelineStatus::Running || !pipeline.is_on_run(run_id) {
                return false;
            }

            pipeline.fail_at(pipeline.current_stage, why);
            self.persist_pipelines(&mut map);
        }

        self.pipeline_changed();

        // The pipeline failed first: a Stop of its running stage would say the engineer stopped it.
        drop(self.cancel(run_id));

        true
    }

    /// Why Autopilot does not start stage `stage` of the pipeline of thread `thread_id`, which it
    /// launched: its agent is over the quota limit. `None` for a pipeline of the engineer's, and
    /// when the quota is not known: work under way is not given up for a reading that failed. A
    /// stage the engineer starts themselves (an approval, a Retry) is not asked about; one that
    /// follows another is, an answered decision's work included.
    pub(super) fn over_quota(&self, thread_id: &str, stage: usize) -> Option<String> {
        let pipeline = self.pipeline(thread_id)?;
        pipeline.autopilot?;
        let agent = &pipeline.stages.get(stage)?.agent;
        let check = lock(&self.quota_check).clone()?;

        panics::catch(|| check(agent)).unwrap_or(None)
    }

    /// Tells the request callback that the pipeline of thread `thread_id` stopped for the engineer,
    /// if it did ([`stopped_for_the_engineer`]). A gate or a decision is told of as closed once it
    /// waits no more ([`Runner::close_settled_waits`]). Nothing once the project closes, which is
    /// the engineer's doing. Called with no lock held.
    pub(super) fn tell_where_it_stopped(&self, thread_id: &str) {
        if self.slots().closed {
            return;
        }

        let told = lock(&self.pipelines)
            .get(thread_id)
            .and_then(stopped_for_the_engineer);
        let Some(told) = told else {
            return;
        };

        // One it waited with before, a question answered with another.
        let before = lock(&self.pipeline_waits).remove(thread_id);
        self.tell_wait_closed(before);

        if told.state != RequestState::Failed {
            lock(&self.pipeline_waits).insert(thread_id.to_owned(), told.clone());
        }
        self.tell_request(&told);

        // Answered while it was told of, its closing may have come before what it was told made:
        // it is told again, now that it is there.
        self.close_settled_waits();
        let waits = told.state != RequestState::Failed;
        if waits && !lock(&self.pipeline_waits).contains_key(thread_id) {
            self.tell_wait_closed(Some(told));
        }
    }

    /// Tells the request callback of each gate and decision it was told of that waits no more:
    /// approved, revised, answered, stopped or ended with its thread. Called as a pipeline changes
    /// ([`Runner::pipeline_changed`]).
    pub(super) fn close_settled_waits(&self) {
        let settled: Vec<RunRequest> = {
            let mut told = lock(&self.pipeline_waits);
            if told.is_empty() {
                return;
            }

            let map = lock(&self.pipelines);
            told.extract_if(|id, wait| {
                let now = map.get(id).and_then(stopped_for_the_engineer);
                now.is_none_or(|now| now.state != wait.state)
            })
            .map(|(_, wait)| wait)
            .collect()
        };
        for wait in settled {
            self.tell_wait_closed(Some(wait));
        }
    }

    fn tell_wait_closed(&self, wait: Option<RunRequest>) {
        if let Some(mut wait) = wait {
            wait.state = RequestState::Closed;
            self.tell_request(&wait);
        }
    }
}

/// Kills the agent of run `run_id`, asked to stop just now, when it is still there after
/// [`FORCE_AFTER`]. It would keep its place among the repository's agents, and the thread's lock
/// that Retry needs, with nobody there to press Stop again.
pub(super) fn force_stop(runner: &Weak<Runner>, run_id: &str) {
    thread::sleep(FORCE_AFTER);
    if let Some(runner) = runner.upgrade()
        && runner.slots().live_slot(run_id).is_some()
    {
        drop(runner.cancel(run_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_turn_is_told_of_for_what_waits_not_for_its_failure() {
        assert!(!is_news(PipelineStatus::Failed, true));
        assert!(is_news(PipelineStatus::Failed, false));
        assert!(is_news(PipelineStatus::AwaitingGate, true));
        assert!(is_news(PipelineStatus::NeedsDecision, true));
    }

    #[test]
    fn a_stage_is_stopped_once_quiet_or_running_too_long() {
        let limits = StageLimits::DEFAULT;
        let (min, hour) = (Duration::from_mins(1), Duration::from_hours(1));
        assert_eq!(limits.exceeded(2 * hour, 29 * min), None);

        let quiet = limits.exceeded(hour, 30 * min).unwrap();
        assert_eq!(
            quiet,
            "stopped: its agent did nothing for 30 min. Retry runs it again"
        );
        let long = limits.exceeded(3 * hour, min).unwrap();
        assert_eq!(
            long,
            "stopped: it ran for 180 min, the most a stage may. Retry runs it again"
        );
    }
}
