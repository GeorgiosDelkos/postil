// What is asked of the server about a plan (src/plans.rs), for the plan's page (plan-view.js): a
// turn of the planner or the judge, an edit, its issues, and a run that starts from it.

import { parseIssueLabels } from "./hub.js";
import {
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  planTag,
  primaryPublishedIssue,
} from "./plan-helpers.js";

export async function fetchJson(url, options) {
  const response = await fetch(url, options);
  const text = await response.text();
  if (!response.ok) {
    let message = text;
    try {
      const parsed = JSON.parse(text);
      if (parsed?.error) message = parsed.error;
    } catch {
      // Plain text error body.
    }
    throw new Error(message || `Request failed (${response.status})`);
  }

  return text ? JSON.parse(text) : null;
}

export function planActions({
  ui,
  upsertPlan,
  syncActiveBadge,
  syncPoll,
  turnState,
  editDraftFor,
  isEditDraftDirty,
  renderMain,
  render,
  onLaunchLane,
  onError,
  onNotice,
}) {
  async function saveEditDraft(plan) {
    const draft = editDraftFor(plan);
    const title = draft.title.trim();
    if (!title) {
      onError?.("Plan title cannot be empty.");

      return;
    }

    ui.savingEdit.add(plan.id);
    renderMain();
    try {
      const summary = draft.summary.trim();
      const approach = draft.approach.trim();
      const steps = parseStepsList(draft.steps);
      const invariants = parseLinesList(draft.invariants);
      const risks = parseLinesList(draft.risks);
      const tests = parseLinesList(draft.tests);
      const hasDoc = Boolean(
        summary || approach || steps.length || invariants.length || risks.length || tests.length,
      );
      const updated = await fetchJson("api/plans/update", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          id: plan.id,
          title,
          goal: draft.goal.trim(),
          labels: parseIssueLabels(draft.labels),
          document: hasDoc
            ? {
                summary: summary || title,
                approach,
                steps,
                invariants,
                risks,
                tests,
              }
            : null,
        }),
      });
      ui.editDrafts.delete(plan.id);
      upsertPlan(updated);
      ui.parts.set(plan.id, "plan");
      onNotice?.("Plan saved.");
      render();
    } catch (error) {
      onError?.(String(error?.message ?? error));
    } finally {
      ui.savingEdit.delete(plan.id);
      renderMain();
    }
  }

  async function updatePlanPatch(planId, patch) {
    try {
      const updated = await fetchJson("api/plans/update", {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ id: planId, ...patch }),
      });
      upsertPlan(updated);
      render();

      return updated;
    } catch (error) {
      onError?.(String(error?.message ?? error));

      // Reconcile native checkboxes/selects back to server state when a PUT fails.
      ui.mainDigest = null;
      render();

      return null;
    }
  }

  // Serializes read-modify-write PUTs per plan so rapid sub-issue or proposal edits compute
  // against the latest server state instead of overwriting each other.
  function queuePlanPatch(planId, buildPatch) {
    const prev = ui.patchQueues.get(planId) ?? Promise.resolve();
    const next = prev.then(async () => {
      const latest = ui.plans.find((p) => p.id === planId);
      if (!latest) return null;

      const patch = buildPatch(latest);
      if (!patch) return latest;

      return updatePlanPatch(planId, patch);
    });
    const settled = next.catch(() => null);
    ui.patchQueues.set(planId, settled);
    void settled.finally(() => {
      if (ui.patchQueues.get(planId) === settled) ui.patchQueues.delete(planId);
    });

    return next;
  }

  // Whether `plan` has edits not saved yet, which what is asked of it would leave out; says so.
  function editsHold(plan) {
    if (!isEditDraftDirty(ui.editDrafts.get(plan.id))) return false;
    onError?.("Save or cancel your edits of the plan first.");
    return true;
  }

  async function sendTurn(plan, promptText, { split = false } = {}) {
    const text = String(promptText ?? "").trim();
    if (!text || ui.startingTurn.has(plan.id) || plan.activeRunId) return;
    if (editsHold(plan)) return;

    ui.lastRunKind.set(plan.id, split ? "split" : "turn");
    ui.startingTurn.add(plan.id);
    ui.turnFrom.set(plan.id, turnState(plan));
    ui.parts.delete(plan.id);
    renderMain();
    try {
      const updated = await fetchJson("api/plans/turn", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          id: plan.id,
          prompt: text,
          agent: plan.agent ?? null,
          model: plan.model ?? null,
          split,
        }),
      });

      // A button beside the box sends its own words: what is written there stays.
      if ((ui.promptDrafts.get(plan.id) ?? "").trim() === text) ui.promptDrafts.set(plan.id, "");
      ui.editDrafts.delete(plan.id);
      upsertPlan(updated);
      render();
    } catch (error) {
      ui.turnFrom.delete(plan.id);
      onError?.(String(error?.message ?? error));
    } finally {
      ui.startingTurn.delete(plan.id);
      renderMain();
    }
  }

  async function triggerJudge(plan) {
    if (!plan.document) {
      onError?.("Draft a plan before requesting a Plan Judge critique.");

      return;
    }

    if (plan.activeRunId || ui.startingTurn.has(plan.id) || editsHold(plan)) return;

    ui.lastRunKind.set(plan.id, "judge");
    ui.startingTurn.add(plan.id);
    ui.turnFrom.set(plan.id, turnState(plan));
    ui.parts.delete(plan.id);
    renderMain();
    try {
      const updated = await fetchJson("api/plans/judge", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ id: plan.id }),
      });
      ui.selectedProposals.delete(plan.id);
      upsertPlan(updated);
      render();
    } catch (error) {
      ui.turnFrom.delete(plan.id);
      onError?.(String(error?.message ?? error));
    } finally {
      ui.startingTurn.delete(plan.id);
      renderMain();
    }
  }

  async function stopRun(plan) {
    try {
      const updated = await fetchJson("api/plans/stop", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ id: plan.id }),
      });
      upsertPlan(updated);
      render();
    } catch (error) {
      onError?.(String(error?.message ?? error));
    }
  }

  async function deletePlan(plan) {
    try {
      await fetchJson(`api/plans?id=${encodeURIComponent(plan.id)}`, { method: "DELETE" });
      ui.loadEpoch += 1;
      ui.lastJson = null;
      ui.plans = ui.plans.filter((p) => p.id !== plan.id);
      ui.editDrafts.delete(plan.id);
      ui.promptDrafts.delete(plan.id);
      ui.selectedProposals.delete(plan.id);
      syncActiveBadge();
      syncPoll();
      render();
      onNotice?.(`Deleted ${planTag(plan.id)}.`);
    } catch (error) {
      onError?.(String(error?.message ?? error));
    }
  }

  async function exportPlanToDocs(plan) {
    if (
      ui.exporting.has(plan.id) ||
      ui.publishing.has(plan.id) ||
      ui.launching.has(plan.id) ||
      plan.activeRunId
    ) {
      return;
    }

    if (isEditDraftDirty(ui.editDrafts.get(plan.id))) {
      onError?.("Save your plan edits before exporting to docs/plans/.");

      return;
    }

    ui.exporting.add(plan.id);
    renderMain();
    try {
      const reply = await fetchJson("api/plans/export", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ id: plan.id }),
      });
      onNotice?.(`Saved plan to ${reply.path}`);
    } catch (error) {
      onError?.(String(error?.message ?? error));
    } finally {
      ui.exporting.delete(plan.id);
      renderMain();
    }
  }

  async function publishPlan(
    plan,
    { publishSubIssues = false, createNew = false, launch = false } = {},
  ) {
    if (ui.publishing.has(plan.id) || ui.launching.has(plan.id) || plan.activeRunId) return;
    if (editsHold(plan)) return;

    ui.publishing.add(plan.id);
    renderMain();
    try {
      const reply = await fetchJson("api/plans/publish", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          id: plan.id,
          publishSubIssues,
          createNew,
        }),
      });
      const updated = reply?.plan ?? plan;
      upsertPlan(updated);
      const count = reply?.issues?.length ?? 0;
      if (reply?.mode === "comment") {
        onNotice?.(`Posted plan to Issue #${reply.issues[0].number}.`);
      } else if (reply?.mode === "split") {
        onNotice?.(`Published parent + ${Math.max(0, count - 1)} linked sub-issues.`);
      } else if (reply?.issues?.[0]) {
        onNotice?.(`Published Issue #${reply.issues[0].number}.`);
      }

      render();
      if (launch) {
        const target = primaryPublishedIssue(updated);
        if (target) {
          await launchIssueLane(updated, target);
        }
      }
    } catch (error) {
      onError?.(String(error?.message ?? error));
    } finally {
      ui.publishing.delete(plan.id);
      renderMain();
    }
  }

  async function launchIssueLane(plan, issue) {
    if (!onLaunchLane || ui.launching.has(plan.id) || editsHold(plan)) return;

    ui.launching.add(plan.id);
    renderMain();
    try {
      await onLaunchLane({
        repoPath: plan.repoPath,
        lane: ui.launchLane,
        kind: "issue",
        number: issue.number,
        title: issue.title || plan.title,
        body: planDocumentToMarkdown(plan) || plan.goal || "",
        url: issue.url || "",
        labels: plan.labels ?? [],
        approvedPlan: plan.document ?? null,
      });
    } catch (error) {
      onError?.(String(error?.message ?? error));
    } finally {
      ui.launching.delete(plan.id);
      renderMain();
    }
  }

  return {
    saveEditDraft,
    queuePlanPatch,
    sendTurn,
    triggerJudge,
    stopRun,
    deletePlan,
    exportPlanToDocs,
    publishPlan,
    launchIssueLane,
  };
}
