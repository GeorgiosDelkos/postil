//! ACP event delivery, turn completion, read-only guards, and analysis/review finalization.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use serde_json::Value;

use super::{Chain, Held, Released, Runner, Slot, Slots};
use crate::acp::{
    Agent, Event, McpServer, PermissionKind, PermissionOption, StopReason, ToolKind, TurnEnd,
};
use crate::agents::AgentChoice;
use crate::analysis;
use crate::error::{Error, Result, error_chain};
use crate::memory::RunMemory;
use crate::notes::Prompt;
use crate::report;
use crate::review::{self, Diff, Finding, Stage};
use crate::run::log::{Entry, Header, Point, Run, run_number};
use crate::run::prompts::prompt_blocks;
use crate::thread::{self, Thread};

/// The number of the run id `id` (`R7`), for a request that names a run.
///
/// # Errors
///
/// [`Error::BadRequest`] when `id` is not `R` and a number.
pub(super) fn checked_run_number(id: &str) -> Result<u64> {
    run_number(id)
        .ok_or_else(|| Error::BadRequest(format!("run id {id:?}: expected R and a number")))
}

/// Whether a run's agent is to start once its worktree is ready ([`Runner::make_for`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    Ready,
    /// Stopped, or the project closed, while the worktree was made.
    Stopped,
    /// The worktree could not be made: why, as its pipeline's stage says it.
    Failed(String),
}

/// An agent's event, on its reader thread: recorded in the current run unless the agent
/// was let go. An agent that exited, or whose turn failed, is let go: the next send starts a
/// fresh one, since a failed turn can mean a broken session (an adapter whose backend died,
/// a sign-in that expired), and a lost conversation costs less than a stuck one.
#[expect(
    clippy::too_many_lines,
    reason = "coordinates slot inspection, lock-free read-only undo, turn finish, and logging"
)]
pub(super) fn on_event(runner: &Weak<Runner>, id: &str, generation: u64, event: Event) {
    let Some(runner) = runner.upgrade() else {
        return;
    };
    // A turn that ended on a refusal of Postil's, saying nothing after it, and not on a Stop,
    // is not the run's end: its agent is told the call stays refused and asked to go on. Grok
    // ends such a turn as cancelled (issue #295), Antigravity as `end_turn` (issue #335).
    // Before anything below, which would end a review's chain, ask for a missing report, and
    // undo a read-only run's edits.
    if let Event::TurnEnded(TurnEnd::Stopped {
        reason: StopReason::Cancelled | StopReason::EndTurn,
        usage,
        cost,
    }) = &event
        && ask_to_go_on(&runner, id, generation, *usage, cost.clone())
    {
        (runner.notify)();

        return;
    }

    let ended_well = matches!(
        event,
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::EndTurn,
            ..
        })
    );

    let ends_turn = matches!(event, Event::TurnEnded(_) | Event::Exited { .. });

    // Each of these ends the turn too.
    let ends_agent = matches!(
        event,
        Event::Exited { .. } | Event::TurnEnded(TurnEnd::Failed(_))
    );

    let (
        run,
        thread,
        root_path,
        responder,
        read_only,
        stage,
        analyzing,
        sidecar,
        planning,
        should_undo,
    ) = {
        let mut slots = runner.slots();
        if slots.let_go(id, generation) {
            // A parked author's events carry its own generation, not the slot's: its exit is
            // told here, and it goes, so the page no longer shows its session.
            let exited = matches!(event, Event::Exited { .. })
                .then(|| slots.drop_exited_author(id, generation))
                .flatten();
            drop(slots);
            if exited.is_some() {
                drop(exited);
                (runner.notify)();
            }

            return;
        }

        let slot = slots.by_thread.get_mut(id).expect("let_go found the slot");
        // Avoid cloning the entire `Thread` (6+ Strings) on every streamed token chunk; only
        // clone it when the turn ends and snapshots/undo/cleanup need the full record.
        let root_path = slot.thread.path.clone();
        let thread = ends_turn.then(|| slot.thread.clone());

        // From the run's header, which never changes: a Stop that ends the chain does not lift
        // read-only for the rest of the proposer's turn.
        let (review, read_only, analyzing, sidecar, planning) =
            slot.run
                .as_ref()
                .map_or((None, false, false, false, false), |run| {
                    let state = run.state();
                    (
                        state.header.review.clone(),
                        state.header.only_reads(),
                        state.header.analysis.is_some(),
                        state.header.remember.is_some() || state.header.review.is_some(),
                        state.header.plan.is_some(),
                    )
                });
        // The review stage this run is, while its review goes on.
        let stage = review.filter(|stage| {
            slot.chain
                .as_ref()
                .is_some_and(|chain| chain.stage == *stage)
        });

        let responder = if matches!(event, Event::Permission(_)) {
            match &slot.agent {
                Held::Ready { agent, .. } => Some(agent.permission_responder()),
                Held::None | Held::Starting(_) => None,
            }
        } else {
            None
        };

        // A stage that does not end well ends its review.
        if ends_turn && !ended_well && stage.is_some() {
            slot.chain = None;
        }

        let run = slot.run.clone();
        let should_undo =
            ends_turn && read_only && run.as_deref().is_some_and(|run| run.state().live());
        (
            run,
            thread,
            root_path,
            responder,
            read_only,
            stage,
            analyzing,
            sidecar,
            planning,
            should_undo,
        )
    };
    // Answer permissions outside `runner.slots()` so a slow or stalled agent connection never
    // blocks other live runs; still answered before the request is logged.
    // While a merge Postil started is under way in the worktree too: an abort or a commit of
    // the agent's would take it out of Postil's hands (`run/conflicts.rs`).
    let merging = matches!(event, Event::Permission(_)) && super::conflicts::merging_in(&root_path);
    let in_pipeline = matches!(event, Event::Permission(_)) && runner.is_pipeline(id);
    let forbid_merge = in_pipeline || merging;
    let known_kind = match (&event, &run) {
        (Event::Permission(req), Some(run)) if req.tool_call.kind.is_none() => {
            run.state().kind_of(&req.tool_call.tool_call_id)
        }
        _ => None,
    };
    let answer = auto_answer(
        responder.as_ref(),
        &event,
        known_kind,
        read_only,
        Forbidden {
            merge: forbid_merge,
            ending_merge: merging,
            github_writes: in_pipeline,
        },
    );

    // Run `undo_read_only` outside `runner.slots()` so 4-6 synchronous git subprocesses never
    // stall concurrent API requests or other live agents. The run is still live and still holds
    // its thread lock file, so no other run can enter the worktree before `Entry::Ended` is logged.
    let undone = match (&run, &thread) {
        (Some(run), Some(thread)) if should_undo => undo_read_only(&runner, run, thread),
        _ => None,
    };

    // If a writable Implement stage (or decision follow-up) ended cleanly with a `needsDecision`
    // escalation, revert any speculative worktree edits before `record_end_snapshot` commits them
    // so the branch stays clean while awaiting the engineer's choice.
    let mut skip_end_snapshot = false;
    // Why a merge Postil started for this turn is still not finished, when it is not: the turn
    // then ends as failed, saying so, with nothing committed.
    let mut unfinished = None;
    // Whether the turn ended asking the engineer for a decision, which it gives in place of a
    // report.
    let mut escalates = false;
    if ends_turn
        && ended_well
        && !read_only
        && let (Some(run), Some(thread)) = (&run, &thread)
    {
        let (run_id, reply) = {
            let state = run.state();
            (state.header.id.clone(), state.reply())
        };
        escalates = runner.may_escalate_decision(id, &run_id)
            && crate::lane::parse_decision_request(&reply).is_some();
        if escalates {
            // A merge Postil started stays under way while the engineer decides, with what
            // the agent resolved so far and nothing committed: undoing the edits would take
            // it back, and the turn that answers is refused `git merge` to start it again.
            if merge_kept_for_decision(&runner, run, thread)
                || !undo_speculative_decision_edits(&runner, run, thread)
            {
                skip_end_snapshot = true;
            }
        } else if run.state().live() {
            unfinished = unfinished_merge(&runner, thread);
            skip_end_snapshot = unfinished.is_some();
        }
    }

    let ended_well = ended_well && unfinished.is_none();
    // A pipeline's author that ended its turn well with no report is asked for it once, in a
    // turn of its own, and its run goes on (issue #229): Claude's adapter can end a turn while
    // subagents the agent started in the background still run, its last words then saying
    // only that they do.
    if ended_well
        && !escalates
        && !read_only
        && !analyzing
        && !sidecar
        && !planning
        && let Some(run) = &run
        && runner.is_running_stage(id, &run.state().header.id)
        && ask_for_report(&runner, id, generation, run, &event, &root_path)
    {
        (runner.notify)();

        return;
    }

    let event = match unfinished {
        Some(error) => Event::TurnEnded(TurnEnd::Failed(error)),
        None => event,
    };

    // An analysis that changed files stores nothing: its tree is not the one it was given.
    let edited = undone.is_some();
    let (released, next) = if ends_turn {
        let Some(finished) = finish_turn_slot(
            &runner,
            id,
            generation,
            ends_agent,
            ended_well,
            analyzing,
            sidecar || planning,
            stage.as_ref(),
            run.as_ref(),
            undone,
        ) else {
            return;
        };
        finished
    } else {
        (Released::default(), None)
    };

    // A request left to the engineer, or one the agent withdrew: the Hub says which runs wait
    // ([`Runner::request_opened`]).
    let opened = match (&event, &answer) {
        (Event::Permission(request), None) => Some(request.number),
        (Event::Question(question), None) => Some(question.number),
        _ => None,
    };

    let withdrawn = match &event {
        Event::Withdrawn { number } => Some(*number),
        _ => None,
    };

    // A call the agent ran without asking, which a gate would have refused: said in the run
    // once it is logged, and in Activity and a notification.
    let unasked = run
        .as_ref()
        .and_then(|run| run.state().watch_call(&event))
        .and_then(|(tool_call, call)| {
            unasked_warning(
                &call,
                read_only,
                || runner.is_pipeline(id),
                || super::conflicts::merging_in(&root_path),
            )
            // Masked before it is kept or shown: a command can hold a token, which the run's
            // warning, the Activity feed, the events file and a notification would spread.
            .map(|call| (tool_call, crate::redact::tokens(&call)))
        });
    if let Some(run) = &run {
        // The agent names files in the worktree it works in.
        let root = root_path.as_path();

        // Before the end is logged, so a reader that sees the end sees what the run changed,
        // and its report. The thread is held exactly when the turn ends.
        if let Some(thread) = &thread
            && !skip_end_snapshot
        {
            runner.record_end_snapshot(run, thread);
        }

        // Read before the end is logged, which releases the thread's lock: the worktree is
        // still the run's.
        let before_end = match (&thread, ended_well && !edited) {
            (Some(thread), true) if analyzing => finish_analysis(&runner, run, thread),
            (_, true) => report_entry(run, root),
            (_, false) => None,
        };

        // A pipeline's writable run is asked for its pull request's text, logged as the
        // report is.
        let pull_text =
            (ends_turn && ended_well && !edited && !read_only && runner.is_pipeline(id))
                .then(|| run.state().written_pull_text())
                .flatten();
        let before_end = pull_text.into_iter().chain(before_end).collect();
        if let Some(ids) = run.record_event(event, before_end, answer, root) {
            runner.mark_sent(run, &ids);
        }

        if let Some((tool_call, call)) = unasked {
            run.record(Entry::Unasked {
                tool_call,
                call: call.clone(),
            });
            // Nobody may be watching the run: the engineer is told at once.
            runner.ran_unasked(id, run, &call);
        }

        if ends_turn && let Some(thread) = &thread {
            runner.forget_deleted_ask(run, thread);
        }

        if let Some(number) = opened {
            runner.request_opened(id, run, number);
        } else if let Some(number) = withdrawn {
            let run_id = run.state().header.id.clone();
            runner.request_closed(id, &run_id, Some(number));
        } else if ends_turn {
            // A request still open as its turn ends waits for nobody any more.
            let run_id = run.state().header.id.clone();
            runner.request_closed(id, &run_id, None);
        }
    }

    // Dropped outside the lock: dropping an agent waits for its process to be reaped.
    drop(released);
    if ends_turn && let (Some(run), Some(thread)) = (&run, &thread) {
        runner.end_analysis_thread(run, thread);
        runner.finish_plan_run(run);
    }

    (runner.notify)();
    if let Some(ended) = next {
        #[cfg(test)]
        runner.pass_next_stage_gate();
        runner.advance(id, &ended);
    } else if ends_turn
        && let Some(ended) = &run
        && !runner.slots().closed
    {
        runner.advance_pipeline(id, ended, ended_well && !edited);
    }
}

/// Why the merge Postil started in `thread`'s worktree cannot be committed as its turn ends
/// ([`super::conflicts::unfinished`]); `None` with no such merge, or a worktree that cannot be
/// opened, which the turn's commit then says.
fn unfinished_merge(runner: &Runner, thread: &Thread) -> Option<String> {
    let home = runner.home.as_deref()?;
    let tree = thread::open(&runner.repo, home, thread).ok()?;
    super::conflicts::unfinished(&tree)
}

/// Whether a merge Postil started is under way in `thread`'s worktree as the live `run`
/// ends its turn asking the engineer for a decision ([`super::conflicts::kept_for_decision`]).
fn merge_kept_for_decision(runner: &Runner, run: &Run, thread: &Thread) -> bool {
    run.state().live()
        && runner
            .home
            .as_deref()
            .and_then(|home| thread::open(&runner.repo, home, thread).ok())
            .is_some_and(|tree| super::conflicts::kept_for_decision(&tree))
}

/// Releases the slot's agent if needed and decides whether a review chain advances to its next
/// stage, as the turn ends, under `runner.slots()` after any read-only undo has finished outside
/// the lock.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper split out of `on_event` to keep `on_event` readable"
)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the turn-end flags already computed in `on_event`"
)]
fn finish_turn_slot(
    runner: &Runner,
    id: &str,
    generation: u64,
    ends_agent: bool,
    ended_well: bool,
    analyzing: bool,
    sidecar: bool,
    stage: Option<&Stage>,
    run: Option<&Arc<Run>>,
    undone: Option<String>,
) -> Option<(Released, Option<Arc<Run>>)> {
    let mut slots = runner.slots();
    if slots.let_go(id, generation) {
        return None;
    }

    let slot = slots.by_thread.get_mut(id).expect("let_go found the slot");
    // An analysis's agent goes with its turn: its thread ends with the run. So does a
    // sidecar's, a memory draft's or a review stage's: no turn goes on in its conversation (a
    // review's next stage starts fresh), and the thread's author, parked beside it, stays.
    let released = if ends_agent || analyzing || sidecar {
        slot.release_agent()
    } else {
        Released::default()
    };

    // Re-verify `slot.chain` under the lock: a non-forced `Runner::cancel()` during unlocked
    // `undo_read_only` may have cleared `slot.chain` without releasing the slot.
    let stage = stage.filter(|stage| {
        slot.chain
            .as_ref()
            .is_some_and(|chain| chain.stage == **stage)
    });
    // Decided under the lock, before the stage's end is logged: a reader that sees the end
    // sees the decision, and no Stop or new review can replace the chain meanwhile. The
    // next stage starts once the end is logged.
    let next = match (stage, run) {
        (Some(stage), Some(run)) if ended_well => {
            decide(slot, run, stage, undone).then(|| Arc::clone(run))
        }
        (_, Some(run)) => {
            // No findings are logged for this end: the run says it, in its log, before the
            // end.
            if let Some(text) = undone {
                run.record(Entry::Undone { text });
            }
            None
        }
        _ => None,
    };

    Some((released, next))
}

/// Ends review stage `stage` of `run`, whose turn ended well in `thread`'s worktree, and decides
/// whether the review goes on: true when the next stage is to start, else false, the chain
/// then cleared. A proposer's findings are logged here, before the end, while the run still
/// takes entries.
fn decide(slot: &mut Slot, run: &Run, stage: &Stage, undone: Option<String>) -> bool {
    let none = review::MemoryBlock::default();
    let (found, memories) = slot.chain.as_ref().map_or((0, &none), |chain| {
        (chain.findings.len(), &chain.work.memories)
    });
    let findings = end_stage(run, stage, found, memories, undone);
    let goes = match (findings, slot.chain.as_mut()) {
        (Some(findings), Some(chain)) => goes_on(chain, findings),
        _ => false,
    };
    if !goes {
        slot.chain = None;
    }

    goes
}

/// What a run says of `call`, a tool call that completed without its agent asking Postil
/// (`RunState::watch_call`): its command, else its title, when a gate of Postil's would have
/// refused it in this run, else `None`. The gates refuse a merge in a pipeline's run, beside a
/// merge of Postil's or in a run that only reads; a push or a GitHub write in a pipeline's run
/// or one that only reads; what ends a merge of Postil's beside it; and what destroys work
/// anywhere. Only those are said: what else an agent runs unasked (its reads, its own list of
/// safe commands) is no gate's to refuse in a run that may write, and a run that only reads
/// undoes its edits as it ends. `in_pipeline` and `merging` are asked only for a call that
/// merges, pushes, writes to GitHub or would end a merge.
///
/// A defence in depth: an agent is started so that it asks (`acp/connection.rs`,
/// `set_asking_mode`, `Process::spawn`), and an agent that still runs such a call without
/// asking (a rule or a grant of the engineer's own, a mode Postil cannot change) is said in
/// its run, though the call has run.
fn unasked_warning(
    call: &super::log::SeenCall,
    read_only: bool,
    in_pipeline: impl FnOnce() -> bool,
    merging: impl FnOnce() -> bool,
) -> Option<String> {
    // A call with a command is read as that command: its title may be the tool's own name
    // (Grok's `run_terminal_command`), which would read as a GitHub MCP tool that runs
    // something.
    let input = call
        .command
        .as_ref()
        .map(|command| serde_json::json!({ "command": command }));

    let (kind, title) = match &call.command {
        Some(command) => (Some(ToolKind::Execute), Some(command.as_str())),
        None => (call.kind, call.title.as_deref()),
    };

    let input = input.as_ref();
    let merge = is_merge_tool_call(kind, title, input);
    let write = is_github_write_tool_call(kind, title, input);
    let ends_merge = ends_merge_tool_call(kind, title, input);
    let refused = if merge || write || ends_merge {
        let in_pipeline = in_pipeline();
        let merging = merging();
        is_destructive_tool_call(kind, title, input, in_pipeline)
            || (merge && (in_pipeline || merging || read_only))
            || (write && (in_pipeline || read_only))
            || (ends_merge && merging)
    } else {
        is_destructive_tool_call(kind, title, input, false)
    };

    refused.then(|| {
        call.command
            .clone()
            .or_else(|| call.title.clone())
            .unwrap_or_default()
    })
}

/// What a run's place forbids its agent's tool calls, beyond what a run that only reads is.
#[derive(Clone, Copy)]
struct Forbidden {
    /// Merging a pull request or a branch: a pipeline's run, or one beside a merge of
    /// Postil's.
    merge: bool,
    /// Ending or committing the merge Postil started in the run's worktree.
    ending_merge: bool,
    /// Changing anything on GitHub, or pushing: a pipeline's run, whose work Postil pushes
    /// and whose findings are the engineer's to file.
    github_writes: bool,
}

/// Answers `event` when it is a permission request to `held`, a ready agent, as Postil does on
/// the engineer's behalf (docs/design.md, "Runs", decided with the owner on 2026-11-23: only a
/// question stops for the engineer), and returns the entry that logs the answer. A run that
/// may only read (a proposing reviewer's, a memory draft's, or one in a thread that only
/// reads) is kept so: only its reads, searches and thinking are allowed (`Fetch` is rejected to
/// prevent exfiltrating local files while processing untrusted text). When `forbidden.merge`
/// is set (all Hub/Autopilot pipelines), any tool call that attempts to merge a pull request
/// or branch (`gh pr merge`, `git merge`, GitHub merge API calls, or merge MCP tools) is
/// always rejected so PRs and branches remain open for the engineer to merge. While a merge
/// Postil started is under way in the run's worktree (`forbidden.ending_merge`), so is any
/// git command that would end it or commit it ([`ends_merge_tool_call`]). When
/// `forbidden.github_writes` is set (a pipeline's run), so is a command that changes GitHub
/// or pushes ([`is_github_write_tool_call`]). `None` for
/// any other event, when no option fits, or when a Stop already answered the request (and
/// logged that) or the agent is gone; the run then shows the request open until it ends.
fn auto_answer(
    responder: Option<&crate::acp::PermissionResponder>,
    event: &Event,
    known_kind: Option<ToolKind>,
    read_only: bool,
    forbidden: Forbidden,
) -> Option<Entry> {
    let (Event::Permission(request), Some(responder)) = (event, responder) else {
        return None;
    };
    let call = &request.tool_call;
    let effective_kind = call.kind.or(known_kind);
    let (title, input) = (call.title.as_deref(), call.raw_input.as_ref());
    let refused = (forbidden.ending_merge && ends_merge_tool_call(effective_kind, title, input))
        || (forbidden.github_writes && is_github_write_tool_call(effective_kind, title, input));
    let kinds = if refused {
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways]
    } else {
        permission_kinds(effective_kind, title, input, read_only, forbidden.merge)
    };
    let option = first_option(&request.options, kinds)?;
    responder.answer_permission(request.number, &option).ok()?;

    Some(Entry::Answer {
        request: request.number,
        option: Some(option),
    })
}

/// Picks the preferred permission response kinds (`Reject*` vs `Allow*`) for an ACP tool call.
///
/// Rejects:
/// - any non-read tool call during a read-only run,
/// - merge tool calls (`gh pr merge`, `git merge`, merge APIs/MCP tools) when `forbid_merge` is
///   set (pipelines), and
/// - irreversible or history-rewriting git commands (`git reset --hard`, `git push --force`,
///   `git clean -f`, `git stash drop/clear`, plus `git rebase` on pipelines) on all runs.
pub(super) fn permission_kinds(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
    read_only: bool,
    forbid_merge: bool,
) -> [PermissionKind; 2] {
    let reads = is_read_only_tool_call(kind, title, input);
    let blocked_merge = forbid_merge && is_merge_tool_call(kind, title, input);
    let blocked_destructive = is_destructive_tool_call(kind, title, input, forbid_merge);

    // Once, else always. With neither offered the request waits for the engineer.
    if blocked_merge || blocked_destructive || (read_only && !reads) {
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways]
    } else {
        [PermissionKind::AllowOnce, PermissionKind::AllowAlways]
    }
}

/// Which class of shell command a permission guard is checking for.
#[derive(Clone, Copy)]
enum ShellGuard {
    /// Merging a PR or git branch (`gh pr merge`, `git merge`, GitHub merge APIs).
    Merge,
    /// Irreversible git commands (`git reset --hard`, force/delete `git push`, `git clean -f`,
    /// `git stash drop/clear`), plus `git rebase` when `forbid_rebase` is true.
    Destructive { forbid_rebase: bool },
    /// What ends or commits a merge under way: `git reset`, `git stash`, `git commit`,
    /// `git cherry-pick`, `git revert`, `git rebase`, `git pull`, `git am`, `git switch`,
    /// and a `git checkout` of anything but named paths.
    EndsMerge,
    /// Changing GitHub or pushing: the write forms of `gh issue`, `gh pr`, `gh release` and
    /// `gh label`, a `gh api` call that writes, and `git push`.
    GitHubWrite,
}

/// Whether an ACP tool permission request would change something on GitHub, or push: a `gh`
/// command that writes ([`gh_tokens_write`]), `git push` in any form, or a GitHub MCP tool
/// that writes ([`is_github_write_mcp_tool`]). A pipeline's agent is refused these: Postil
/// pushes its branch and opens its pull request, and what the agent finds beside its task is
/// for the engineer to file. Reading stays allowed (`gh issue view`, `gh pr view`, `gh pr
/// diff`, `gh pr checks`, a `gh api` GET).
///
/// Only a command the agent asks permission for, and shows, is seen: one run without asking
/// (the agent's own permission mode decides), a script file that calls `gh`, or `curl` with a
/// token of its own passes unseen.
pub(super) fn is_github_write_tool_call(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
) -> bool {
    if matches!(
        kind,
        Some(
            ToolKind::Read
                | ToolKind::Search
                | ToolKind::Think
                | ToolKind::Edit
                | ToolKind::Delete
                | ToolKind::Move
                | ToolKind::SwitchMode
                | ToolKind::Fetch
        )
    ) {
        return false;
    }
    if let Some(title) = title
        && matches!(kind, None | Some(ToolKind::Other))
        && is_github_write_mcp_tool(title)
    {
        return true;
    }
    tool_call_matches_shell_guard(kind, title, input, ShellGuard::GitHubWrite)
}

/// The verbs a GitHub MCP tool that writes begins with (`create_issue`, `merge_pull_request`,
/// `rerun_failed_jobs`); one that reads begins with `get_`, `list_` or `search_`.
const GITHUB_MCP_WRITE_VERBS: &[&str] = &[
    "create_", "update_", "delete_", "add_", "remove_", "submit_", "run_", "rerun_", "cancel_",
    "fork_", "assign_", "request_", "merge_", "push_", "edit_", "close_", "reopen_", "dismiss_",
    "mark_", "star_", "unstar_", "lock_", "unlock_", "set_", "manage_",
];

/// Whether `title` names a GitHub MCP tool that writes: one whose name begins with a verb that
/// changes something ([`GITHUB_MCP_WRITE_VERBS`]), or ends in `_write` (`issue_write`), so
/// that a tool a newer server adds is refused rather than let through. The server's name
/// before it, when the adapter gives one (`mcp__github__`, `github:`), is to name GitHub;
/// another server's tools are not GitHub's to guard.
fn is_github_write_mcp_tool(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    let mut parts = lower.rsplit([':', '/', '.']);
    let tail = parts.next().unwrap_or(&lower).trim();
    let mut names = tail.rsplit("__");
    let tool = names.next().unwrap_or(tail);
    let server = names.next().or_else(|| parts.next()).map(str::trim);
    if server.is_some_and(|server| !server.contains("github") && server != "gh") {
        return false;
    }

    tool.ends_with("_write")
        || GITHUB_MCP_WRITE_VERBS
            .iter()
            .any(|verb| tool.starts_with(verb))
}

/// The first two words of `gh <args>` that are not flags, lowercased (`pr`, `view`); a flag
/// that takes a value (`-R owner/repo`) is passed over with it.
fn gh_words(args: &[String]) -> (Option<String>, Option<String>) {
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() && words.len() < 2 {
        let arg = args[i].as_str();
        if matches!(arg, "-R" | "--repo" | "-H" | "--hostname") {
            i += 2;
            continue;
        }

        if !arg.starts_with('-') {
            words.push(arg.to_ascii_lowercase());
        }

        i += 1;
    }

    let mut words = words.into_iter();

    (words.next(), words.next())
}

/// Whether `gh <args>` changes something on GitHub. Of the groups that can (`issue`, `pr`,
/// `release`, `label`, `repo`, `workflow`, `run`, `secret`, `variable`, `gist`, `cache`,
/// `project`, `ruleset`), only the subcommands known to read, or to work on this machine
/// alone (`gh pr checkout`, `gh repo clone`), are let through, so one this list does not know
/// is refused rather than run; `gh api` is refused when it writes ([`gh_api_writes`]). Every
/// other `gh` command is let through (`gh auth status`, `gh search issues`, `gh status`).
fn gh_tokens_write(args: &[String]) -> bool {
    let (Some(group), sub) = gh_words(args) else {
        return false;
    };
    let reads: &[&str] = match group.as_str() {
        "issue" => &["list", "ls", "view", "status"],
        "pr" => &["list", "ls", "view", "diff", "checks", "status", "checkout"],
        "release" => &["list", "view", "download"],
        "label" | "secret" | "cache" => &["list"],
        "repo" => &["list", "view", "clone", "gitignore", "license"],
        "workflow" => &["list", "view"],
        "run" => &["list", "view", "watch", "download"],
        "variable" => &["list", "get"],
        "gist" => &["list", "view", "clone"],
        "project" => &["list", "view", "field-list", "item-list"],
        "ruleset" => &["list", "view", "check"],
        "api" => {
            // Every argument is read: the method and the fields come on either side of the
            // endpoint, and no flag before `api` is one of them.
            return gh_api_writes(args);
        }
        _ => return false,
    };
    // With no subcommand `gh` prints the group's help.
    sub.is_some_and(|sub| !reads.contains(&sub.as_str()))
}

/// Whether `gh api <args>` writes: a method other than GET or HEAD (`-X`, `--method`), or
/// fields (`-f`, `-F`, `--field`, `--raw-field`, `--input`) with no method, which `gh` sends
/// as a POST. A GraphQL call is always a POST with fields: it writes when any argument
/// holds a mutation, or when its query cannot be seen: read from a file (`query=@file`,
/// `--input`), or holding a `$` or a backtick, as a shell variable or a command substitution
/// would put it there (a GraphQL variable's `$` is refused with them).
fn gh_api_writes(args: &[String]) -> bool {
    let mut method: Option<String> = None;
    let mut fields = false;
    let mut graphql = false;
    let mut unseen_query = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: usize| args.get(i + 1).map_or("", String::as_str);
        if matches!(arg, "-X" | "--method") {
            method = Some(value(i).to_ascii_uppercase());
            i += 2;
            continue;
        }

        if let Some(inline) = arg
            .strip_prefix("--method=")
            .or_else(|| arg.strip_prefix("-X").filter(|rest| !rest.is_empty()))
        {
            method = Some(inline.to_ascii_uppercase());
        } else if matches!(arg, "-f" | "-F" | "--field" | "--raw-field" | "--input") {
            fields = true;
            unseen_query |= value(i).starts_with("query=@") || arg == "--input";
            i += 2;
            continue;
        } else if let Some(inline) = ["--field=", "--raw-field=", "--input=", "-f", "-F"]
            .into_iter()
            .find_map(|flag| arg.strip_prefix(flag))
        {
            fields = true;
            unseen_query |= inline.starts_with("query=@") || arg.starts_with("--input=");
        } else if !arg.starts_with('-') {
            graphql |= arg.eq_ignore_ascii_case("graphql");
        }

        i += 1;
    }

    if graphql {
        return unseen_query
            || args.iter().any(|arg| {
                arg.to_ascii_lowercase().contains("mutation") || arg.contains(['$', '`'])
            });
    }

    match method.as_deref() {
        Some("GET" | "HEAD") => false,
        Some(_) => true,
        None => fields,
    }
}

/// Whether an ACP tool permission request runs a git command that would take a merge under
/// way out of Postil's hands: end it (`git reset` in any form, `git stash`, a checkout of
/// another commit or branch), commit it (`git commit`), or start another operation on the
/// branch (`git cherry-pick`, `git revert`, `git rebase`, `git pull`, `git am`). What a
/// resolution needs stays allowed: `git add`, `git rm`, `git status`, `git diff`, and
/// `git checkout --ours`/`--theirs`/`-- <paths>`. `git merge` is the merge guard's.
pub(super) fn ends_merge_tool_call(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
) -> bool {
    if matches!(
        kind,
        Some(
            ToolKind::Read
                | ToolKind::Search
                | ToolKind::Think
                | ToolKind::Edit
                | ToolKind::Delete
                | ToolKind::Move
                | ToolKind::SwitchMode
                | ToolKind::Fetch
        )
    ) {
        return false;
    }
    tool_call_matches_shell_guard(kind, title, input, ShellGuard::EndsMerge)
}

/// Whether `git <cmd>` would end or commit a merge under way ([`ShellGuard::EndsMerge`]).
fn git_tokens_end_merge(cmd: &GitCommand<'_>) -> bool {
    let sub = cmd.subcommand.to_ascii_lowercase();
    match sub.as_str() {
        "reset" | "commit" | "cherry-pick" | "revert" | "rebase" | "pull" | "am" | "switch" => true,
        // Listing and showing the stash touch nothing; every other form saves or restores.
        "stash" => !cmd
            .rest
            .first()
            .is_some_and(|action| matches!(action.as_str(), "list" | "show")),
        // A checkout of named paths, or of one side of a conflict, is how a path is
        // resolved; any other form moves `HEAD` or the whole working tree.
        "checkout" => !cmd
            .rest
            .iter()
            .any(|arg| matches!(arg.as_str(), "--" | "--ours" | "--theirs")),
        _ => false,
    }
}

/// Whether an ACP tool permission request attempts an irreversible or history-rewriting git
/// command (`git reset --hard`, force/delete `git push`, `git clean -f`, `git stash drop/clear`,
/// and — when `forbid_rebase` is true on pipelines — `git rebase`). File edits, reads, and safe
/// git commands (`git reset HEAD file`, `git push origin branch`, `git clean -n`) return `false`.
pub(super) fn is_destructive_tool_call(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
    forbid_rebase: bool,
) -> bool {
    if matches!(
        kind,
        Some(
            ToolKind::Read
                | ToolKind::Search
                | ToolKind::Think
                | ToolKind::Edit
                | ToolKind::Delete
                | ToolKind::Move
                | ToolKind::SwitchMode
                | ToolKind::Fetch
        )
    ) {
        return false;
    }
    tool_call_matches_shell_guard(
        kind,
        title,
        input,
        ShellGuard::Destructive { forbid_rebase },
    )
}

/// Whether an ACP tool permission request attempts to merge a pull request or git branch
/// (e.g. `gh pr merge`, `git merge`, GitHub merge API calls, or a merge MCP tool). Read-only
/// git inspection commands like `git merge-base` and `git merge-tree`, file edits, and normal
/// build/test commands return `false`.
pub(super) fn is_merge_tool_call(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
) -> bool {
    if matches!(
        kind,
        Some(
            ToolKind::Read
                | ToolKind::Search
                | ToolKind::Think
                | ToolKind::Edit
                | ToolKind::Delete
                | ToolKind::Move
                | ToolKind::SwitchMode
        )
    ) {
        return false;
    }

    if let Some(title) = title
        && matches!(kind, None | Some(ToolKind::Other))
        && is_merge_mcp_tool(title)
    {
        return true;
    }

    if let Some(input) = input
        && let Some(url) = input.get("url").and_then(Value::as_str)
        && is_github_merge_api_arg(url)
    {
        return true;
    }

    tool_call_matches_shell_guard(kind, title, input, ShellGuard::Merge)
}

/// Inspects an execute/other ACP tool call's `input` (`command`, `cmd`, `script`, `args`, `argv`)
/// and execute `title` against `guard`.
fn tool_call_matches_shell_guard(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
    guard: ShellGuard,
) -> bool {
    if let Some(input) = input {
        let extra_args: Vec<String> = ["args", "argv"]
            .into_iter()
            .find_map(|key| input.get(key).and_then(Value::as_array))
            .map_or_default(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });

        for key in ["command", "cmd", "script"] {
            if let Some(val) = input.get(key) {
                if let Some(text) = val.as_str() {
                    if command_matches_guard(text, guard, 0) {
                        return true;
                    }
                    if !extra_args.is_empty() {
                        let mut combined = tokenize_shell_segment(text);
                        combined.extend(extra_args.iter().cloned());
                        if tokens_match_guard(&combined, guard, 0) {
                            return true;
                        }
                    }
                }
                if let Some(arr) = val.as_array() {
                    let mut tokens: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    tokens.extend(extra_args.iter().cloned());
                    if !tokens.is_empty() && tokens_match_guard(&tokens, guard, 0) {
                        return true;
                    }
                }
            }
        }
        if !extra_args.is_empty() && tokens_match_guard(&extra_args, guard, 0) {
            return true;
        }
    }

    if matches!(kind, None | Some(ToolKind::Execute | ToolKind::Other))
        && let Some(title) = title
    {
        let trimmed = title.trim();
        let candidate = trimmed
            .strip_prefix("Run ")
            .or_else(|| trimmed.strip_prefix("Run: "))
            .or_else(|| trimmed.strip_prefix("run "))
            .or_else(|| trimmed.strip_prefix("Execute "))
            .unwrap_or(trimmed);
        if command_matches_guard(candidate, guard, 0) {
            return true;
        }
    }

    false
}

fn is_merge_mcp_tool(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    let tail = lower.rsplit([':', '/', '.']).next().unwrap_or(&lower);
    let tool = tail.rsplit("__").next().unwrap_or(tail);

    matches!(
        tool,
        "merge_pull_request"
            | "merge-pull-request"
            | "mergepullrequest"
            | "merge_pr"
            | "merge-pr"
            | "mergepr"
            | "merge_branch"
            | "merge-branch"
            | "enable_pull_request_auto_merge"
            | "enable_auto_merge"
            | "auto_merge_pr"
    )
}

fn command_matches_guard(command: &str, guard: ShellGuard, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    for segment in split_shell_segments(command) {
        let tokens = tokenize_shell_segment(&segment);
        if tokens_match_guard(&tokens, guard, depth) {
            return true;
        }
    }
    false
}

/// Splits a shell command into statements on unquoted separators (`;`, `|`, `&`, `\n`, `(`, `)`,
/// `{`, `}`), and extracts inner bodies of `$(...)` and backtick substitutions (even inside double
/// quotes) so nested compound commands like `echo "$(echo ok && gh pr merge 1)"` are split too.
/// The command a substitution stands in keeps a mark of it, `$(` or a backtick, where its
/// value would go: what it says cannot be seen there.
fn split_shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    // Quote state stack: bottom entry is the top-level shell; each `$(` pushes a fresh unquoted
    // subshell frame so double-quoting the outer `"$(...)"` does not hide `;`/`&&`/`|` inside it.
    let mut frames: Vec<(bool, bool)> = vec![(false, false)]; // (in_single, in_double)
    let mut in_backtick = false;
    let mut escaped = false;
    let mut chars = command.chars().peekable();

    let flush = |segments: &mut Vec<String>, current: &mut String| {
        if current.trim().is_empty() {
            current.clear();
        } else {
            segments.push(std::mem::take(current));
        }
    };

    while let Some(ch) = chars.next() {
        let (in_single, in_double) = frames.last_mut().expect("at least one frame");

        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }

        if ch == '\\' && !*in_single {
            current.push(ch);
            escaped = true;
            continue;
        }

        if ch == '\'' && !*in_double {
            *in_single = !*in_single;
            current.push(ch);
            continue;
        }

        if ch == '"' && !*in_single {
            *in_double = !*in_double;
            current.push(ch);
            continue;
        }

        if !*in_single && ch == '$' && chars.peek() == Some(&'(') {
            chars.next();
            current.push_str("$(");
            flush(&mut segments, &mut current);
            frames.push((false, false));
            continue;
        }

        if !*in_single && ch == '`' {
            if !in_backtick {
                current.push('`');
            }

            flush(&mut segments, &mut current);
            if in_backtick {
                in_backtick = false;
                if frames.len() > 1 {
                    frames.pop();
                }
            } else {
                in_backtick = true;
                frames.push((false, false));
            }

            continue;
        }

        if !*in_single && !*in_double {
            if ch == ')' {
                flush(&mut segments, &mut current);
                if frames.len() > 1 {
                    frames.pop();
                }
                continue;
            }
            if matches!(ch, ';' | '|' | '&' | '\n' | '\r' | '(' | '{' | '}') {
                flush(&mut segments, &mut current);
                continue;
            }
        }

        current.push(ch);
    }

    flush(&mut segments, &mut current);

    segments
}

fn tokenize_shell_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }

        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }

        if ch == '\'' && !in_double {
            in_single = !in_single;
            has_token = true;
            continue;
        }

        if ch == '"' && !in_single {
            in_double = !in_double;
            has_token = true;
            continue;
        }

        if !in_single && !in_double && ch.is_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut current));
                has_token = false;
            }
            continue;
        }

        current.push(ch);
        has_token = true;
    }

    if has_token {
        tokens.push(current);
    }

    tokens
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

fn exe_basename(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

enum WrapperAction {
    Advance(usize),
    Matched(bool),
    Stop,
}

fn step_shell_wrapper(
    tokens: &[String],
    idx: usize,
    guard: ShellGuard,
    depth: usize,
) -> WrapperAction {
    let tok = tokens[idx].as_str();
    if is_env_assignment(tok)
        || matches!(
            tok,
            "!" | "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "(" | "{"
        )
    {
        return WrapperAction::Advance(idx + 1);
    }

    let bin = exe_basename(tok).to_ascii_lowercase();

    match bin.as_str() {
        "command" | "builtin" | "nohup" | "time" => {
            let mut next = idx + 1;
            while next < tokens.len() && tokens[next].starts_with('-') {
                next += 1;
            }
            WrapperAction::Advance(next)
        }
        "exec" => {
            let mut next = idx + 1;
            while next < tokens.len() && tokens[next].starts_with('-') {
                next += if tokens[next] == "-a" { 2 } else { 1 };
            }
            WrapperAction::Advance(next)
        }
        "eval" => {
            let joined = tokens[idx + 1..].join(" ");
            WrapperAction::Matched(command_matches_guard(&joined, guard, depth + 1))
        }
        "env" => {
            let mut next = idx + 1;
            while next < tokens.len() {
                let flag = tokens[next].as_str();
                if matches!(flag, "-S" | "--split-string") {
                    if let Some(script) = tokens.get(next + 1)
                        && command_matches_guard(script, guard, depth + 1)
                    {
                        return WrapperAction::Matched(true);
                    }
                    next += 2;
                } else if matches!(flag, "-u" | "--unset" | "-C" | "--chdir") {
                    next += 2;
                } else if flag.starts_with('-') || is_env_assignment(flag) {
                    next += 1;
                } else {
                    break;
                }
            }
            WrapperAction::Advance(next)
        }
        "sudo" => {
            let mut next = idx + 1;
            while next < tokens.len() {
                let flag = tokens[next].as_str();
                if matches!(
                    flag,
                    "-u" | "-g" | "-h" | "-p" | "-C" | "-T" | "-D" | "-r" | "-t"
                ) {
                    next += 2;
                } else if flag.starts_with('-') || is_env_assignment(flag) {
                    next += 1;
                } else {
                    break;
                }
            }
            WrapperAction::Advance(next)
        }
        "timeout" => {
            let mut next = idx + 1;
            while next < tokens.len() && tokens[next].starts_with('-') {
                let flag = tokens[next].as_str();
                next += if matches!(flag, "-k" | "--kill-after" | "-s" | "--signal") {
                    2
                } else {
                    1
                };
            }

            if next < tokens.len() {
                next += 1;
            }

            WrapperAction::Advance(next)
        }
        "sh" | "bash" | "zsh" | "dash" => {
            WrapperAction::Matched(shell_dash_c_matches_guard(&tokens[idx + 1..], guard, depth))
        }
        _ => WrapperAction::Stop,
    }
}

fn shell_dash_c_matches_guard(args: &[String], guard: ShellGuard, depth: usize) -> bool {
    let mut sub = 0;
    let mut saw_c = false;
    while sub < args.len() {
        let arg = args[sub].as_str();
        if arg == "--" {
            sub += 1;
            break;
        }

        if let Some(flags) = arg.strip_prefix('-').filter(|f| !f.starts_with('-')) {
            if flags.contains('c') {
                saw_c = true;
            }
            // `-o <opt>` or combined short flags ending in `o` (e.g. `-euo pipefail`) consume
            // the following argument as the shell option name, not the script operand.
            sub += if flags.ends_with('o') { 2 } else { 1 };
            continue;
        }

        if let Some(flags) = arg.strip_prefix('+').filter(|f| !f.is_empty()) {
            sub += if flags.ends_with('o') { 2 } else { 1 };
            continue;
        }

        if arg.starts_with("--") {
            sub += 1;
            continue;
        }

        break;
    }

    saw_c
        && args
            .get(sub)
            .is_some_and(|script| command_matches_guard(script, guard, depth + 1))
}

fn tokens_match_guard(tokens: &[String], guard: ShellGuard, depth: usize) -> bool {
    if depth > 4 || tokens.is_empty() {
        return false;
    }

    let mut idx = 0;
    while idx < tokens.len() {
        match step_shell_wrapper(tokens, idx, guard, depth) {
            WrapperAction::Advance(next) => idx = next,
            WrapperAction::Matched(matched) => return matched,
            WrapperAction::Stop => break,
        }
    }

    let Some(first) = tokens.get(idx) else {
        return false;
    };
    let bin = exe_basename(first).to_ascii_lowercase();
    let rest = &tokens[idx + 1..];

    match guard {
        ShellGuard::Merge => match bin.as_str() {
            "git" => git_matches_guard(rest, guard, depth),
            "gh" => gh_tokens_attempt_merge(rest),
            "curl" | "http" | "wget" => rest.iter().any(|t| is_github_merge_api_arg(t)),
            _ => false,
        },
        ShellGuard::GitHubWrite => match bin.as_str() {
            "git" => git_matches_guard(rest, guard, depth),
            "gh" => gh_tokens_write(rest),
            _ => false,
        },
        ShellGuard::Destructive { .. } | ShellGuard::EndsMerge => {
            bin == "git" && git_matches_guard(rest, guard, depth)
        }
    }
}

/// Parsed global options and subcommand of a `git` invocation.
struct GitCommand<'a> {
    subcommand: &'a str,
    rest: &'a [String],
    /// True when `-c` / `--config-env` disables `clean.requireForce` (or sets it from env).
    clean_no_require_force: bool,
    /// True when `-c` / `--config-env` enables `pull.rebase` (or sets it from env).
    pull_rebase_config: bool,
    /// Inline `-c alias.<name>=<value>` overrides declared before the subcommand.
    aliases: Vec<(String, String)>,
}

/// Parses `git <global-flags> <subcommand> <rest>`, capturing relevant `-c` / `--config-env`
/// overrides so inline config cannot bypass subcommand guards.
fn parse_git_command(args: &[String]) -> Option<GitCommand<'_>> {
    let mut clean_no_require_force = false;
    let mut pull_rebase_config = false;
    let mut aliases = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();

        if let Some(entry) = git_config_arg(args, &mut i) {
            apply_git_config_override(
                entry,
                &mut clean_no_require_force,
                &mut pull_rebase_config,
                &mut aliases,
            );
            continue;
        }

        if matches!(
            arg,
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix"
        ) {
            i += 2;
            continue;
        }

        if arg.starts_with('-') {
            i += 1;
            continue;
        }

        return Some(GitCommand {
            subcommand: arg,
            rest: &args[i + 1..],
            clean_no_require_force,
            pull_rebase_config,
            aliases,
        });
    }

    None
}

/// Extracts `(raw_entry, from_env)` for `-c <entry>`, `-c<entry>`, `--config-env <entry>`, or
/// `--config-env=<entry>`, advancing `i` past the consumed argument(s).
fn git_config_arg<'a>(args: &'a [String], i: &mut usize) -> Option<(&'a str, bool)> {
    let arg = args[*i].as_str();
    if arg == "-c" {
        let val = args.get(*i + 1).map_or("", String::as_str);
        *i += 2;

        return Some((val, false));
    }

    if let Some(val) = arg.strip_prefix("-c").filter(|s| !s.is_empty()) {
        *i += 1;

        return Some((val, false));
    }

    if arg == "--config-env" {
        let val = args.get(*i + 1).map_or("", String::as_str);
        *i += 2;

        return Some((val, true));
    }

    if let Some(val) = arg.strip_prefix("--config-env=") {
        *i += 1;

        return Some((val, true));
    }

    None
}

fn apply_git_config_override(
    (entry, from_env): (&str, bool),
    clean_no_require_force: &mut bool,
    pull_rebase_config: &mut bool,
    aliases: &mut Vec<(String, String)>,
) {
    let (key, val) = match entry.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (entry.trim(), None),
    };
    if key.eq_ignore_ascii_case("clean.requireforce") {
        // `--config-env` pulls an unknown runtime value; fail closed.
        let keeps_force = !from_env
            && val.is_none_or(|v| {
                v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("yes")
                    || v.eq_ignore_ascii_case("on")
                    || v == "1"
            });
        *clean_no_require_force = !keeps_force;
    } else if key.eq_ignore_ascii_case("pull.rebase") {
        let disables = !from_env
            && val.is_some_and(|v| {
                v.eq_ignore_ascii_case("false")
                    || v.eq_ignore_ascii_case("no")
                    || v.eq_ignore_ascii_case("off")
                    || v == "0"
            });
        *pull_rebase_config = !disables;
    } else if let Some(alias_name) = key
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("alias."))
        .map(|_| &key[6..])
        && !alias_name.is_empty()
    {
        if from_env {
            aliases.push((alias_name.to_owned(), "!__env_alias__".to_owned()));
        } else if let Some(rhs) = val {
            aliases.push((alias_name.to_owned(), rhs.to_owned()));
        }
    }
}

/// Evaluates `git <args>` against `guard`, expanding inline `-c alias.<subcommand>=...` overrides.
fn git_matches_guard(args: &[String], guard: ShellGuard, depth: usize) -> bool {
    let Some(cmd) = parse_git_command(args) else {
        return false;
    };
    if let Some((_, rhs)) = cmd
        .aliases
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case(cmd.subcommand))
    {
        if rhs == "!__env_alias__" {
            return true;
        }

        if let Some(shell_cmd) = rhs.strip_prefix('!') {
            return command_matches_guard(shell_cmd, guard, depth + 1);
        }

        let mut expanded = vec!["git".to_owned()];
        expanded.extend(tokenize_shell_segment(rhs));
        expanded.extend(cmd.rest.iter().cloned());
        return tokens_match_guard(&expanded, guard, depth + 1);
    }
    match guard {
        ShellGuard::Merge => cmd.subcommand.eq_ignore_ascii_case("merge"),
        ShellGuard::EndsMerge => git_tokens_end_merge(&cmd),
        ShellGuard::GitHubWrite => cmd.subcommand.eq_ignore_ascii_case("push"),
        ShellGuard::Destructive { forbid_rebase } => {
            git_tokens_are_destructive(&cmd, forbid_rebase)
        }
    }
}

/// Whether `arg` is `full` or an unambiguous prefix of `full` at least as long as `min_prefix`.
fn is_long_flag_prefix(arg: &str, min_prefix: &str, full: &str) -> bool {
    arg.len() >= min_prefix.len() && arg.starts_with(min_prefix) && full.starts_with(arg)
}

/// Whether `git <cmd>` is an irreversible or history-rewriting operation (`reset --hard`,
/// force/delete/prune `push`, `clean -f`, `stash drop/clear`, or `rebase` / `pull --rebase` when
/// `forbid_rebase` is set).
fn git_tokens_are_destructive(cmd: &GitCommand<'_>, forbid_rebase: bool) -> bool {
    let sub = cmd.subcommand;
    let rest = cmd.rest;
    if sub.eq_ignore_ascii_case("reset") {
        return rest
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| is_long_flag_prefix(a, "--ha", "--hard"));
    }

    if sub.eq_ignore_ascii_case("push") {
        return git_push_is_destructive(rest);
    }

    if sub.eq_ignore_ascii_case("clean") {
        return git_clean_is_destructive(rest, cmd.clean_no_require_force);
    }

    if sub.eq_ignore_ascii_case("stash") {
        // Real `git stash` requires its subcommand immediately after `stash`; inspecting
        // `rest.first()` avoids false positives on `git stash -m drop` or `git stash -- drop`.
        return rest.first().is_some_and(|action| {
            action.eq_ignore_ascii_case("drop") || action.eq_ignore_ascii_case("clear")
        });
    }

    if forbid_rebase {
        if sub.eq_ignore_ascii_case("rebase") {
            return true;
        }
        if sub.eq_ignore_ascii_case("pull") {
            return git_pull_uses_rebase(rest, cmd.pull_rebase_config);
        }
    }

    false
}

/// Whether `git push <rest>` force-pushes, mirrors, prunes, or deletes a remote ref.
fn git_push_is_destructive(rest: &[String]) -> bool {
    let mut i = 0;
    let mut after_double_dash = false;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if !after_double_dash && arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }

        if !after_double_dash {
            if matches!(
                arg,
                "-o" | "--push-option" | "--repo" | "--receive-pack" | "--exec"
            ) {
                i += 2;
                continue;
            }

            let flag_name = arg.split_once('=').map_or(arg, |(name, _)| name);
            if matches!(arg, "-f" | "-d")
                || is_long_flag_prefix(arg, "--for", "--force")
                || is_long_flag_prefix(flag_name, "--force-w", "--force-with-lease")
                || is_long_flag_prefix(arg, "--force-i", "--force-if-includes")
                || is_long_flag_prefix(arg, "--m", "--mirror")
                || is_long_flag_prefix(arg, "--de", "--delete")
                || is_long_flag_prefix(arg, "--pru", "--prune")
            {
                return true;
            }

            if let Some(short) = arg.strip_prefix('-').filter(|f| !f.starts_with('-')) {
                // Only characters before the first `'o'` are flags; anything after `'o'` is the
                // attached `-o` push-option value. If `'o'` is last, the next token is its value.
                let flags = short.split('o').next().unwrap_or("");
                if flags.contains('f') || flags.contains('d') {
                    return true;
                }

                i += if short.find('o') == Some(short.len() - 1) {
                    2
                } else {
                    1
                };
                continue;
            }

            if arg.starts_with("--") {
                i += 1;
                continue;
            }
        }

        // Positional refspec: `+src:dst` force-updates and `:dst` deletes a remote ref.
        if arg.starts_with('+') || arg.starts_with(':') {
            return true;
        }

        i += 1;
    }

    false
}

/// Whether `git clean <rest>` actually deletes untracked files (has `-f`/`--force` or
/// `clean.requireForce=false`, without an active dry-run flag).
fn git_clean_is_destructive(rest: &[String], no_require_force: bool) -> bool {
    let mut has_force = no_require_force;
    let mut has_dry_run = false;
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if arg == "--" {
            break;
        }

        // `-e <pattern>` / `--exclude <pattern>` consumes the next token as a glob pattern so
        // `-e -n` cannot disguise a destructive clean as a dry run.
        if arg == "-e" || (!arg.contains('=') && is_long_flag_prefix(arg, "--e", "--exclude")) {
            i += 2;
            continue;
        }

        if is_long_flag_prefix(arg, "--f", "--force") {
            has_force = true;
        } else if is_long_flag_prefix(arg, "--d", "--dry-run") {
            has_dry_run = true;
        } else if is_long_flag_prefix(arg, "--no-d", "--no-dry-run") {
            has_dry_run = false;
        } else if let Some(short) = arg.strip_prefix('-').filter(|f| !f.starts_with('-')) {
            let flags = short.split('e').next().unwrap_or("");
            if flags.contains('f') {
                has_force = true;
            }

            if flags.contains('n') {
                has_dry_run = true;
            }

            // `-e` consumes the next token only when the first `'e'` is the last char of `short`
            // (not when an attached pattern like `-e*.exe` happens to end with `'e'`).
            if short.find('e') == Some(short.len() - 1) {
                i += 2;
                continue;
            }
        }

        i += 1;
    }

    has_force && !has_dry_run
}

/// Whether `git pull <rest>` rebases instead of merging (via `-r`, `--rebase`, or `pull.rebase`).
fn git_pull_uses_rebase(rest: &[String], config_rebase: bool) -> bool {
    let mut rebase = config_rebase;
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if arg == "--" {
            break;
        }

        if matches!(
            arg,
            "-s" | "--strategy"
                | "-X"
                | "--strategy-option"
                | "-o"
                | "--server-option"
                | "--upload-pack"
                | "--depth"
                | "--shallow-since"
                | "--shallow-exclude"
                | "--negotiation-tip"
                | "-j"
                | "--jobs"
        ) {
            i += 2;
            continue;
        }

        if is_long_flag_prefix(arg, "--no-r", "--no-rebase") {
            rebase = false;
        } else if let Some((name, val)) = arg.split_once('=')
            && is_long_flag_prefix(name, "--reb", "--rebase")
        {
            rebase = !val.eq_ignore_ascii_case("false");
        } else if is_long_flag_prefix(arg, "--reb", "--rebase") {
            rebase = true;
        } else if let Some(short) = arg.strip_prefix('-').filter(|f| !f.starts_with('-')) {
            let flags = short.split(['s', 'X', 'o', 'j', 'S']).next().unwrap_or("");
            if flags.contains('r') {
                rebase = true;
            }
            if let Some(pos) = short.find(['s', 'X', 'o', 'j'])
                && pos == short.len() - 1
            {
                i += 2;
                continue;
            }
        }

        i += 1;
    }

    rebase
}

fn gh_tokens_attempt_merge(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-R" | "--repo" | "-H" | "--hostname") {
            i += 2;
            continue;
        }

        if arg.starts_with('-') {
            i += 1;
            continue;
        }

        if arg.eq_ignore_ascii_case("pr") {
            let mut j = i + 1;
            while j < args.len() {
                let sub = args[j].as_str();
                if matches!(sub, "-R" | "--repo" | "-H" | "--hostname") {
                    j += 2;
                    continue;
                }

                if sub.starts_with('-') {
                    j += 1;
                    continue;
                }

                return sub.eq_ignore_ascii_case("merge");
            }

            return false;
        }

        if arg.eq_ignore_ascii_case("api") {
            return args[i + 1..].iter().any(|t| is_github_merge_api_arg(t));
        }

        return false;
    }
    false
}

fn is_github_merge_api_arg(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    if lower.contains("mergepullrequest") || lower.contains("enablepullrequestautomerge") {
        return true;
    }

    let path = lower
        .split('?')
        .next()
        .unwrap_or(&lower)
        .trim_end_matches('/');

    (path.contains("/pulls/") && path.ends_with("/merge")) || path.ends_with("/merges")
}

/// Whether an ACP tool permission request is read-only and safe to allow during read-only runs
/// (proposing reviewers, memory drafts, read threads). ACP adapters classify MCP tools as
/// [`ToolKind::Other`], so read-only `hippius-mem` tools are allowlisted by name while mutating
/// memory tools and all other `Other` tools remain rejected. `taste` reads and writes by its
/// `action`, which the name does not say: it is allowed only when `input`, the call's own
/// arguments, names an action that reads. A call that does not show its arguments is not known
/// to be one, and is rejected.
pub(crate) fn is_read_only_tool_call(
    kind: Option<ToolKind>,
    title: Option<&str>,
    input: Option<&Value>,
) -> bool {
    if matches!(
        kind,
        Some(ToolKind::Read | ToolKind::Search | ToolKind::Think)
    ) {
        return true;
    }

    if !matches!(kind, None | Some(ToolKind::Other)) {
        return false;
    }

    let Some(title) = title.map(str::trim) else {
        return false;
    };
    let lower = title.to_ascii_lowercase();
    let suffix = lower
        .strip_prefix("mcp__")
        .or_else(|| lower.strip_prefix("mcp:"))
        .or_else(|| lower.strip_prefix("mcp/"))
        .unwrap_or(&lower);
    let rest = suffix
        .strip_prefix("hippius-mem")
        .or_else(|| suffix.strip_prefix("hippius_mem"));
    let mem_tool = rest.and_then(|after| {
        after
            .strip_prefix("__")
            .or_else(|| after.strip_prefix(':'))
            .or_else(|| after.strip_prefix('/'))
            .or_else(|| after.strip_prefix('.'))
    });

    match mem_tool {
        Some("recall" | "get" | "brief" | "history") => true,
        // `append`, `remove`, `set`, `accept` and the rest change the team's taste, or this
        // machine's, at once.
        Some("taste") => input
            .and_then(|input| input.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|action| matches!(action, "list" | "get" | "consolidate" | "proposals")),
        _ => false,
    }
}

/// Moves `chain` to its next stage, given the findings of the stage that ended. Returns
/// whether there is one to start: not past the last reviewer, and not a judge with nothing
/// to judge.
fn goes_on(chain: &mut Chain, findings: Vec<Finding>) -> bool {
    chain.findings.extend(findings);
    chain.stage.reviewer += 1;
    chain.stage.reviewer <= chain.stage.reviewers
        && !(chain.stage.judges() && chain.findings.is_empty())
}

/// Ends review stage `stage` of `run`, whose turn ended well, before its end is logged: a
/// proposer's findings are read from its reply (numbered after the `found` before it, a memory
/// kept only when `memories`, the stage's block, held it) and logged. `undone` says why the
/// proposer's edits were put back ([`undo_read_only`]), if it made any. Returns the findings for
/// the next stage; `None` when the review ends here: this was the judge, or a proposer changed
/// files.
fn end_stage(
    run: &Run,
    stage: &Stage,
    found: usize,
    memories: &review::MemoryBlock,
    undone: Option<String>,
) -> Option<Vec<Finding>> {
    if stage.judges() {
        return None;
    }

    let (reply, denied) = {
        let state = run.state();
        (
            state.reply(),
            state
                .last_denied_permission()
                .filter(|d| d.after_last_message),
        )
    };
    let (findings, problem) = match review::findings_in(&reply, found + 1, memories) {
        Ok(findings) => (findings, None),
        Err(problem) => {
            if let Some(denied) = denied {
                (
                    Vec::new(),
                    Some(format!(
                        "reviewer ended without findings after {}",
                        denied.describe(true)
                    )),
                )
            } else {
                (Vec::new(), Some(problem))
            }
        }
    };

    // Edits end the review, so no judge takes a changed tree for the reviewed one.
    let edited = undone.is_some();

    run.record(Entry::Findings {
        findings: findings.clone(),
        problem: undone.or(problem),
    });

    (!edited).then_some(findings)
}

/// [`undo_read_only`] for a run a forced Stop or a close ends, whose end the agent does not
/// report: only while it is live, and the run logs what was undone.
pub(super) fn undo_if_live(runner: &Runner, run: &Run, thread: &Thread) {
    if !run.state().live() {
        return;
    }
    if let Some(text) = undo_read_only(runner, run, thread) {
        run.record(Entry::Undone { text });
    }
}

/// When `run` may only read (a proposing reviewer's, a memory draft's in any thread, or any run
/// of a thread that only reads) and changed `thread`'s worktree, puts the worktree back to the
/// thread's branch at its tip ([`Repo::reset_to`], ignored files kept) and returns what the run
/// says about it; `None` for any other run, or one that changed nothing. Called however the
/// turn ends, a Stop and a close included: edits left there would be taken in by the next run's
/// commit, and by Apply with it.
///
/// Such a run may only read, but an agent that edits without asking is not stopped by the
/// permission rule. An edit made through a command reports no diff, one it committed leaves
/// no change, and one on another branch leaves `HEAD` anywhere, so the worktree is asked for
/// all three: a change, another branch checked out, or the branch moved. A worktree that
/// cannot be asked counts as changed. Runs git in the worktree, opened by [`thread::open`]:
/// `status`, `branch`, `rev-parse`, and the reset when needed.
pub(super) fn undo_read_only(runner: &Runner, run: &Run, thread: &Thread) -> Option<String> {
    // The turn's end and a forced Stop or a close may both ask: one at a time. Re-check
    // `live()` once `undo_busy` is clear so a reader thread resuming after forced Stop/close
    // never runs `git reset_to` after the run released its thread lock.
    {
        let mut state = run.wait_while(|state| state.undo_busy);
        if !state.live() {
            return None;
        }
        state.undo_busy = true;
    }

    let undone = undo_read_only_now(runner, run, thread);
    run.git_ended(|state| state.undo_busy = false);

    undone
}

/// [`undo_read_only`], once no other caller undoes in the worktree.
fn undo_read_only_now(runner: &Runner, run: &Run, thread: &Thread) -> Option<String> {
    // Who changed files: a proposing reviewer, by its place in the review, or the agent of a
    // read-only run: a run of a thread that only reads, or a memory draft in any thread.
    let reviewer = {
        let state = run.state();
        match &state.header.review {
            Some(stage) if !stage.judges() => Some(stage.reviewer),
            _ if state.header.read_only => None,
            _ => return None,
        }
    };

    let home = runner.home.as_deref()?;
    let said = |undone: String| {
        Some(match reviewer {
            Some(reviewer) => format!(
                "reviewer {reviewer} changed files, though it may only read: {undone}, and \
                 the review stops here"
            ),
            None => format!("the agent changed files, though it may only read: {undone}"),
        })
    };
    let tree = match thread::open(&runner.repo, home, thread) {
        Ok(tree) => tree,
        Err(error) => {
            return said(format!(
                "its worktree could not be opened: {}",
                error_chain(&error)
            ));
        }
    };
    let moved = (|| {
        Ok::<_, Error>(
            !tree.changed()?.is_empty()
                || tree.branch()? != thread.branch
                || tree.head()?.as_deref() != Some(thread.tip.as_str()),
        )
    })()
    .unwrap_or(true);
    if !moved && !run.state().has_completed_diffs() {
        return None;
    }

    match tree.reset_to(&thread.branch, &thread.tip) {
        Ok(()) => said("its changes were undone".to_owned()),
        Err(error) => said(format!(
            "its changes could not be undone: {}",
            error_chain(&error)
        )),
    }
}

/// Resets any speculative edits an agent made before returning `needsDecision: true` so the
/// branch stays clean at `thread.tip` until the engineer decides how to proceed. Returns `true`
/// when the worktree is clean (or the run already ended), and `false` when checking or resetting
/// the worktree failed so the caller skips committing speculative edits.
fn undo_speculative_decision_edits(runner: &Runner, run: &Run, thread: &Thread) -> bool {
    {
        let mut state = run.wait_while(|state| state.undo_busy);
        if !state.live() {
            return true;
        }
        state.undo_busy = true;
    }

    let clean = match runner
        .home
        .as_deref()
        .map(|home| thread::open(&runner.repo, home, thread))
    {
        Some(Ok(tree)) => {
            let dirty = (|| {
                Ok::<_, Error>(
                    !tree.changed()?.is_empty()
                        || tree.branch()? != thread.branch
                        || tree.head()?.as_deref() != Some(thread.tip.as_str()),
                )
            })()
            .unwrap_or(true);
            !dirty || tree.reset_to(&thread.branch, &thread.tip).is_ok()
        }
        _ => false,
    };

    run.git_ended(|state| state.undo_busy = false);

    clean
}

/// The id of the first of `options` of the first kind in `kinds` that has one; `None` when
/// none of `options` is of any of them.
fn first_option(options: &[PermissionOption], kinds: [PermissionKind; 2]) -> Option<String> {
    kinds
        .into_iter()
        .find_map(|kind| options.iter().find(|option| option.kind == kind))
        .map(|option| option.option_id.clone())
}

/// The agent `slots` keep for the thread `first` when it ran `followed`, the slot's run, and
/// still runs: the one a follow-up or a memory draft of `followed` goes on with. An evicted
/// thread's agent, kept in another window, worked in a worktree that is gone. The kept agent
/// goes on with its own choice, model included, whatever the settings now say: a slot changed
/// since must not drop the conversation or switch its model (decided 2026-11-26). Only a fresh
/// agent takes the settings' choice.
pub(super) fn kept_agent(
    slots: &Slots,
    first: &str,
    evicted: bool,
    followed: &Arc<Run>,
) -> Option<Kept> {
    let slot = slots.by_thread.get(first).filter(|_| !evicted)?;
    // The author parked beside a sidecar, or after one, when there is one: a memory draft or a
    // review never takes the author's conversation (`Slot::park`).
    if !slot
        .kept_run()
        .is_some_and(|run| Arc::ptr_eq(run, followed))
    {
        return None;
    }
    match slot.kept() {
        // The kept run is `followed`, and the caller names the agent from that run, so the
        // kept agent is always the run's own agent: only whether it still runs is checked.
        Held::Ready { choice, agent, .. } if agent.is_alive() => Some(Kept {
            choice: choice.clone(),
            reviewed: slot.author.as_ref().is_some_and(|author| author.reviewed),
            opencode_in: agent.opencode_in().map(Path::to_path_buf),
        }),
        Held::Ready { .. } | Held::Starting(_) | Held::None => None,
    }
}

/// A thread's kept agent, as [`kept_agent`] finds it: its choice, whether a review ran beside
/// it since its last turn, and the folder it was started in when it may be OpenCode.
pub(super) struct Kept {
    pub(super) choice: AgentChoice,
    pub(super) reviewed: bool,
    pub(super) opencode_in: Option<PathBuf>,
}

/// The entry that logs the author's report of `run`, a turn that ended well, read from its
/// reply in `root` (`report::read`); `None` for a review stage, which logs findings instead,
/// and for a run that only reads, which was asked for none. The caller logs it with the run's
/// end, under one hold of the run: a forced stop or a close that ends the run first takes
/// neither. Asks the file system whether each step's path exists, so it is never called under
/// the `Slots` lock.
fn report_entry(run: &Run, root: &Path) -> Option<Entry> {
    let reply = {
        let state = run.state();
        // A run that a forced stop or a close ended takes no entry: no file is read for it.
        if state.header.review.is_some() || state.header.read_only || !state.live() {
            return None;
        }
        state.reply()
    };
    Some(match report::read(&reply, root) {
        Ok(report) => Entry::Report { report },
        Err(problem) => Entry::NoReport { problem },
    })
}

/// Why the reply of `run`, whose turn just ended well, holds no report its author could be
/// asked again for (`report::read`); `None` when it holds one, when it was asked once already
/// ([`Entry::ReportAsked`]), or when the run ended or the engineer asked it to stop. Asks the
/// file system whether each step's path exists, so it is never called under the `Slots` lock.
fn missing_report(run: &Run, root: &Path) -> Option<String> {
    let reply = {
        let state = run.state();
        if !state.may_ask_for_report() {
            return None;
        }
        state.reply()
    };
    report::read(&reply, root).err()
}

/// Whether the agent thread `id` holds is an OpenCode that would be refused in its folder now: a
/// plugin its turn wrote there may load at its next prompt, so it gets none. Reads files, so it
/// is never called under the `Slots` lock.
fn holds_refused_opencode(runner: &Runner, id: &str) -> bool {
    let opencode_in = match runner.slots().by_thread.get(id).map(|slot| &slot.agent) {
        Some(Held::Ready { agent, .. }) => agent.opencode_in().map(Path::to_path_buf),
        _ => None,
    };

    opencode_in.is_some_and(|folder| crate::acp::opencode_refused_in(&folder))
}

/// Asks the agent of thread `id`, number `generation`, for the report its turn of `run`, which
/// `event` ended well, holds none of ([`missing_report`], with `root` the worktree), in a turn
/// of its own ([`report::ASK_MISSING`]), and logs that it was asked, with what the turn that
/// ended used. Asked under one hold of the slots, the Stop checked again under the run's
/// state ([`Run::record_report_asked`]), so no Stop, replacement or close comes between.
/// False when it was not asked: the reply holds a report, the agent was let go, is not ready,
/// or no longer runs `run`, may load a plugin written since it started
/// ([`holds_refused_opencode`]), the engineer asked it to stop, or the prompt could not be sent;
/// the turn's end is then logged as any other is.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper split out of `on_event`, taking what it already holds"
)]
fn ask_for_report(
    runner: &Runner,
    id: &str,
    generation: u64,
    run: &Arc<Run>,
    event: &Event,
    root: &Path,
) -> bool {
    let Event::TurnEnded(TurnEnd::Stopped { usage, cost, .. }) = event else {
        return false;
    };

    let Some(problem) = missing_report(run, root) else {
        return false;
    };

    if holds_refused_opencode(runner, id) {
        return false;
    }

    let slots = runner.slots();
    if slots.let_go(id, generation) {
        return false;
    }

    let Some(slot) = slots.by_thread.get(id) else {
        return false;
    };
    let Held::Ready { agent, .. } = &slot.agent else {
        return false;
    };

    if !slot.run.as_ref().is_some_and(|own| Arc::ptr_eq(own, run)) {
        return false;
    }

    let ask = [crate::acp::ContentBlock::Text {
        text: report::ASK_MISSING.to_owned(),
    }];

    // Sent before it is logged: this runs on the agent's reader, so nothing of the new turn
    // is read before the entry is written.
    run.record_report_asked(problem, *usage, cost.clone(), || agent.prompt(&ask).is_ok())
}

/// Asks the agent of thread `id`, number `generation`, whose turn just ended as cancelled or
/// `end_turn`, to go on, when that turn ended on a refusal of Postil's
/// ([`RunState::stopped_on_refusal`]): Grok 1.0.116 ends its whole turn, as cancelled, on any
/// rejected permission request, whichever rejecting option is chosen (its own docs: rejecting
/// a permission card "ends the turn and refuses the call"), and offers no option that refuses
/// a call and goes on (issue #295). Antigravity (agy 1.6.1) ends its turn as `end_turn`, with
/// no word, right after its `deny` (issue #335). So a run that may only read would end at its
/// agent's first try at something else, with no answer. A turn that says anything after the
/// refusal, or works on another call, is not taken for one that stopped on it.
///
/// The gate stands: the call was refused, and the prompt ([`go_on_prompt`]) says it will be
/// again. Asked in the same session, under one hold of the slots, as the report is
/// ([`ask_for_report`]), and logged ([`Entry::GoOnAsked`]) with what the turn that ended
/// used. False when it was not asked: the turn did not end on a refusal, the engineer asked
/// the run to stop, the agent was asked [`super::log::GO_ON_LIMIT`] times already, was let go,
/// is not ready, may load a plugin written since it started ([`holds_refused_opencode`]), or the
/// prompt could not be sent; the turn's end is then logged as any other.
///
/// [`RunState::stopped_on_refusal`]: super::log::RunState::stopped_on_refusal
fn ask_to_go_on(
    runner: &Runner,
    id: &str,
    generation: u64,
    usage: Option<crate::acp::PromptUsage>,
    cost: Option<crate::acp::UsageCost>,
) -> bool {
    // Most turns end on no refusal: no file is read for them.
    let run = runner
        .slots()
        .by_thread
        .get(id)
        .and_then(|slot| slot.run.clone());
    if run.is_none_or(|run| run.state().stopped_on_refusal().is_none())
        || holds_refused_opencode(runner, id)
    {
        return false;
    }

    let slots = runner.slots();
    if slots.let_go(id, generation) {
        return false;
    }

    let Some(slot) = slots.by_thread.get(id) else {
        return false;
    };
    let (Held::Ready { agent, .. }, Some(run)) = (&slot.agent, &slot.run) else {
        return false;
    };
    let read_only = run.state().header.only_reads();

    // Sent before it is logged: this runs on the agent's reader, so nothing of the new turn
    // is read before the entry is written.
    run.record_go_on_asked(usage, cost, |refused| {
        let ask = [crate::acp::ContentBlock::Text {
            text: go_on_prompt(refused, read_only),
        }];
        agent.prompt(&ask).is_ok()
    })
}

/// What an agent that ended its turn on a refusal of `refused` is told: that the refusal is
/// Postil's rule for this run (one that may only read, when `read_only`), that the call will be
/// refused again in any form, and to finish its task without it. It names no way around the
/// gate, and asks for none.
pub(crate) fn go_on_prompt(refused: &str, read_only: bool) -> String {
    let why = if read_only {
        "this run may only read and search: it may not change files, run commands, fetch \
         URLs, or call tools that can write"
    } else {
        "Postil's gates forbid it in this run (Postil itself merges, pushes and writes to \
         GitHub, and refuses commands that destroy work)"
    };
    format!(
        "Postil refused your tool call {refused}, because {why}. This is Postil's rule for this \
         run, not a fault of the call: it will be refused again, in this form or any other, so \
         do not retry it or look for another way to do the same thing. Go on with your task \
         without it, using what you may still do, and finish your reply as your task asks, \
         with any block it asks for."
    )
}

/// Merges the reply of `run`, an analysis whose turn ended well in `thread`'s worktree, into
/// the analysis ([`analysis::merge`]), and returns the entry that says why nothing was stored,
/// if nothing was; `None` once stored, and for a run that is not an analysis or whose end a
/// forced stop or a close claimed first ([`Run::claim_end`]). Its own claim keeps those from
/// ending the run, and so from freeing the worktree, while it reads there. The caller logs it
/// with the run's end, while the run still holds its thread's lock, so no window starts a run
/// in the worktree meanwhile. Reads every cited file in the worktree and takes `analysis.lock`, so
/// it is never called under the `Slots` lock.
fn finish_analysis(runner: &Runner, run: &Run, thread: &Thread) -> Option<Entry> {
    let (asked, id, reply, denied) = {
        let state = run.state();
        (
            state.header.analysis.clone()?,
            state.header.id.clone(),
            state.reply(),
            state
                .last_denied_permission()
                .filter(|d| d.after_last_message),
        )
    };

    // A forced Stop or a close that claimed the end first ends the run: nothing is stored.
    if !run.claim_end() {
        return None;
    }

    #[cfg(test)]
    runner.pass_merge_gate();

    // A run has a thread only with a home: `thread::plan` refuses one without.
    let home = runner.home.as_deref()?;
    let problem = match thread::open(&runner.repo, home, thread) {
        Ok(tree) => match analysis::merge(&runner.repo, &tree, &id, &asked, &reply) {
            Ok(()) => return None,
            Err(problem) => match denied {
                Some(denied) => format!(
                    "the agent ended without an analysis after {}",
                    denied.describe(true)
                ),
                None => problem,
            },
        },
        Err(error) => format!(
            "its worktree could not be opened, so nothing was stored: {}",
            error_chain(&error)
        ),
    };

    Some(Entry::NoAnalysis { problem })
}

/// Says on `run` that no snapshot was taken, and why: the run goes on, without its changes
/// view ([`Runner::commit_worktree`] says what became of the work).
pub(super) fn no_snapshot(run: &Run, error: &Error) {
    run.state().problem.get_or_insert(format!(
        "no snapshot of the files was taken: {}",
        error_chain(error)
    ));
}

/// The message of the commit a snapshot at `point` makes for the run `header` describes: what
/// was asked, so the branch reads as the thread's history. A commit before a run takes only
/// what was left in the worktree since the last one (a commit that failed, or a hand edit).
pub(super) fn commit_message(
    header: &Header,
    point: Point,
    pipeline_label: Option<&str>,
) -> String {
    let id = &header.id;
    if point == Point::Before {
        return format!("Postil: work left in the worktree before {id}");
    }
    match (&header.review, &header.follow_up) {
        (Some(stage), _) => format!(
            "Postil {id}: reviewer {} of {} on {}",
            stage.reviewer, stage.reviewers, stage.of
        ),
        (None, Some(follow_up)) => format!(
            "Postil {id}: follow-up of {}\n\n{}\n",
            follow_up.of,
            follow_up.text.trim_end()
        ),
        (None, None) => {
            if let Some(label) = pipeline_label {
                format!("Postil {id}: {label}\n")
            } else {
                format!(
                    "Postil {id}: notes {}\n\n{}\n",
                    header.notes.join(", "),
                    header.prompt.trim_end()
                )
            }
        }
    }
}

/// The files `diffs` edit, each once, in the order first edited.
pub(super) fn edited_files(diffs: &[Diff]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for diff in diffs {
        if !files.contains(&diff.path) {
            files.push(diff.path.clone());
        }
    }
    files
}

/// Sends the prompt to a running agent. Its notes are marked sent once the agent shows it
/// took the turn ([`Run::record_event`]).
///
/// A kept agent can send an update for its previous turn after replying to it. One that
/// arrives after this prompt was sent counts as the sign, though the agent may not have
/// read the prompt yet: ACP's updates carry no turn, so the two cannot be told apart.
/// The risk is accepted. The reader reads each line as the agent writes it, and a send
/// takes a request from the page, so only an update the agent holds back after its reply
/// can land here.
///
/// The prompt links files in `root`, the worktree the agent works in.
pub(super) fn begin(agent: &Agent, run: &Run, ids: &[String], prompt: &Prompt, root: &Path) {
    run.set_model(agent.model());
    if !ids.is_empty() {
        run.state().unmarked = Some(ids.to_vec());
    }

    let blocks = prompt_blocks(prompt, root);
    if let Err(error) = agent.prompt(&blocks) {
        return run.record(Entry::Failed {
            error: error_chain(&error),
        });
    }

    run.record(Entry::Started);
}

/// The MCP servers `memory` gives `run`'s agent. A notice that it gives none goes on `run` at
/// once, so a run that then fails to start says it too: the notice is given once
/// ([`Memory::for_run`]), unless the run has one already ([`first_memory_notice`]).
pub(super) fn mcp_servers(run: &Run, memory: RunMemory) -> Vec<McpServer> {
    match memory {
        RunMemory::Server(server) => vec![server],
        RunMemory::None { notice } => {
            if let Some(notice) = notice {
                first_memory_notice(run, notice);
            }
            Vec::new()
        }
    }
}

/// Gives `run` the memory notice `notice` unless it has one: the first stays. A review's
/// recall that failed comes before the start finds no server or the agent refuses it, and says
/// why the review has no memories.
pub(super) fn first_memory_notice(run: &Run, notice: String) {
    run.state().memory_notice.get_or_insert(notice);
}
