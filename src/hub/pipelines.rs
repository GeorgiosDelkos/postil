//! The lane pipeline working on each Hub item, summed up for the page.

use std::collections::HashMap;
#[cfg(test)]
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::hub::{HubItem, canonical_or_raw};
use crate::lane::{Lane, WorkKind};
use crate::repo::Repo;
use crate::run::pipeline::{self, PipelineRun, PipelineStatus, StageStatus};

/// Compact per-stage snapshot surfaced in the Hub for an active or recent pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineStageSummary {
    pub(crate) label: String,
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
    pub(crate) status: StageStatus,
    #[serde(default)]
    pub(crate) run_id: Option<String>,
}

/// Compact summary of the PR attached to a pipeline's thread, if one has been opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelinePrSummary {
    pub(crate) url: String,
    pub(crate) state: crate::thread::PullState,
    #[serde(default)]
    pub(crate) is_draft: Option<bool>,
}

/// Compact summary of the active or latest lane pipeline for a Hub issue/PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineSummary {
    pub(crate) id: String,
    pub(crate) lane: Lane,
    pub(crate) status: PipelineStatus,
    pub(crate) current_stage: usize,
    pub(crate) stages: Vec<HubPipelineStageSummary>,
    #[serde(default)]
    pub(crate) active_run_id: Option<String>,
    pub(crate) created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pull_request: Option<HubPipelinePrSummary>,
    #[serde(default)]
    pub(crate) pr_review_submitted: bool,
    #[serde(default)]
    pub(crate) writable_pr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thread_state: Option<crate::thread::State>,
}

/// Attaches the active (or most recent finished) lane pipeline summary to each Hub item.
/// Uses live in-memory `open_pipelines` for `open_repo_root`, and reads persisted `pipelines.json`
/// summaries (skipping externalized `.diff` files) for any other monitored repositories.
#[cfg(test)]
pub(crate) fn attach_pipelines(
    items: &mut [HubItem],
    open_repo_root: Option<&str>,
    open_pipelines: &[PipelineRun],
) {
    let mut live_by_repo = HashMap::new();
    if let Some(root) = open_repo_root {
        live_by_repo.insert(canonical_or_raw(root), open_pipelines.to_vec());
    }
    attach_pipelines_with_repos(items, &live_by_repo, |path| {
        Repo::open(Path::new(path)).ok().map(Arc::new)
    });
}

/// As [`attach_pipelines`], resolving repository handles through `resolve_repo` and using live
/// in-memory pipelines for every repo present in `live_by_repo` (open repo + pooled background
/// runners) before falling back to persisted `pipelines.json` summaries.
pub(crate) fn attach_pipelines_with_repos(
    items: &mut [HubItem],
    live_by_repo: &HashMap<String, Vec<PipelineRun>>,
    resolve_repo: impl Fn(&str) -> Option<Arc<Repo>>,
) {
    let mut canonical_cache: HashMap<String, String> = HashMap::new();
    let mut repo_cache: HashMap<String, Option<Arc<Repo>>> = HashMap::new();
    let mut best_cache: HashMap<String, HashMap<(WorkKind, u64), PipelineRun>> = HashMap::new();
    let mut threads_cache: HashMap<String, HashMap<String, crate::thread::Thread>> = HashMap::new();
    for item in items.iter_mut() {
        let item_canonical = canonical_cache
            .entry(item.repo_path.clone())
            .or_insert_with(|| canonical_or_raw(&item.repo_path));
        let best_by_item = best_cache.entry(item_canonical.clone()).or_insert_with(|| {
            if let Some(live) = live_by_repo.get(item_canonical) {
                index_best_pipelines(live.iter().cloned())
            } else {
                let repo = repo_cache
                    .entry(item_canonical.clone())
                    .or_insert_with(|| resolve_repo(&item.repo_path));
                let disk = repo.as_deref().map_or_else(Vec::new, |r| {
                    pipeline::read_pipelines_summary(&r.postil_dir().join("pipelines.json"))
                });
                index_best_pipelines(disk.into_iter())
            }
        });
        let Some(best) = best_by_item.get(&(item.kind, item.number)) else {
            item.pipeline = None;
            continue;
        };
        let threads = threads_cache
            .entry(item_canonical.clone())
            .or_insert_with(|| {
                let repo = repo_cache
                    .entry(item_canonical.clone())
                    .or_insert_with(|| resolve_repo(&item.repo_path));
                repo.as_deref()
                    .and_then(|r| crate::thread::all(r).ok())
                    .map_or_default(|list| list.into_iter().map(|t| (t.id.clone(), t)).collect())
            });
        item.pipeline = Some(summarize_pipeline(best, threads));
    }
}

fn pipeline_rank(p: &PipelineRun) -> (bool, u64, &str) {
    (p.status.is_active(), p.created_at, p.id.as_str())
}

fn index_best_pipelines(
    pipelines: impl Iterator<Item = PipelineRun>,
) -> HashMap<(WorkKind, u64), PipelineRun> {
    let mut best: HashMap<(WorkKind, u64), PipelineRun> = HashMap::new();
    for p in pipelines {
        let key = (p.kind, p.number);
        let replace = best
            .get(&key)
            .is_none_or(|cur| pipeline_rank(&p) > pipeline_rank(cur));
        if replace {
            best.insert(key, p);
        }
    }
    best
}

fn summarize_pipeline(
    best: &PipelineRun,
    threads: &HashMap<String, crate::thread::Thread>,
) -> HubPipelineSummary {
    let active_run_id = best
        .stages
        .get(best.current_stage)
        .and_then(|s| s.run_id.clone())
        .or_else(|| best.stages.iter().rev().find_map(|s| s.run_id.clone()))
        .or_else(|| Some(best.id.clone()));
    let thread = threads.get(&best.id);
    let pull_request = thread.and_then(|t| {
        t.pull_request.as_ref().map(|pr| HubPipelinePrSummary {
            url: pr.url.clone(),
            state: pr.state,
            is_draft: pr.is_draft,
        })
    });
    HubPipelineSummary {
        id: best.id.clone(),
        lane: best.lane,
        status: best.status,
        current_stage: best.current_stage,
        stages: best
            .stages
            .iter()
            .map(|s| HubPipelineStageSummary {
                label: s.label.clone(),
                agent: s.agent.clone(),
                model: s.model.clone(),
                status: s.status,
                run_id: s.run_id.clone(),
            })
            .collect(),
        active_run_id,
        created_at: best.created_at,
        pull_request,
        pr_review_submitted: best.pr_review_submitted.is_some(),
        writable_pr: best.writable_pr,
        thread_state: thread.map(|t| t.state.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::evaluate_issue;
    use crate::hub::tests::sample_issue;

    #[test]
    fn attach_pipelines_prefers_active_pipeline_and_resolves_current_stage_run_id() {
        use crate::lane::StageKind;
        use crate::run::pipeline::PipelineStageRecord;
        use crate::settings::CapabilityTier;

        let make_pipe =
            |id: &str, status: PipelineStatus, created_at: u64, run_id: &str| PipelineRun {
                id: id.to_owned(),
                lane: Lane::Custom,
                kind: WorkKind::Issue,
                number: 80,
                title: "kill_group(0)".to_owned(),
                body: String::new(),
                url: String::new(),
                labels: Vec::new(),
                base_branch: None,
                head_branch: None,
                head_oid: None,
                pr_diff: None,
                human_gate: false,
                use_memory: false,
                status,
                current_stage: 0,
                stages: vec![PipelineStageRecord {
                    index: 0,
                    kind: StageKind::Implement,
                    label: "Implementer".to_owned(),
                    tier: CapabilityTier::Standard,
                    agent: "Antigravity".to_owned(),
                    model: Some("Gemini 4 Neon".to_owned()),
                    command: String::new(),
                    read_only: false,
                    diverse: false,
                    run_id: Some(run_id.to_owned()),
                    status: StageStatus::Running,
                    error: None,
                }],
                plan: None,
                plan_reply: None,
                plan_judge: None,
                accepted_proposals: Vec::new(),
                extra_instructions: None,
                ci_context: None,
                revision_feedback: None,
                findings: Vec::new(),
                memories: Vec::new(),
                implement_run_id: None,
                history_run_ids: Vec::new(),
                pr_review_submitted: None,
                writable_pr: false,
                owner_pid: Some(std::process::id()),
                created_at,
                seen: None,
            };

        let mut items = vec![evaluate_issue(
            "/tmp/r",
            "postil",
            sample_issue(80, "kill_group(0)", &["bug"]),
            Vec::new(),
            &[],
        )];
        let pipelines = vec![
            make_pipe("R5", PipelineStatus::Completed, 200, "R5"),
            make_pipe("R6", PipelineStatus::Running, 100, "R6"),
        ];
        attach_pipelines(&mut items, Some("/tmp/r"), &pipelines);
        let attached = items[0]
            .pipeline
            .as_ref()
            .expect("active pipeline attached");
        assert_eq!(attached.id, "R6");
        assert_eq!(attached.status, PipelineStatus::Running);
        assert_eq!(attached.active_run_id.as_deref(), Some("R6"));
    }
}
