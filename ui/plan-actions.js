// What is asked of the server about a plan (src/plans.rs), for the plan's page (plan-view.js): a
// turn of the planner or the judge, an edit, its issues, and a run that starts from it.

import { errorText } from "./dom.js";
import { fetchFromCommit } from "./first-commit.js";
import { parseIssueLabels } from "./hub.js";
import { editedDocument } from "./plan-editor.js";
import {
  planDocumentToMarkdown,
  planTag,
  planStart,
  publishedWords,
  subIssueDocument,
} from "./plan-helpers.js";

const fetchJson = async (url, options) => readJson(await fetch(url, options));

async function readJson(response) {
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

const jsonInit = (body, method) => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(body),
});

// Sends `body` to `url` as JSON, and resolves to the JSON it answers with.
export const sendJson = (url, body, method = "POST") => fetchJson(url, jsonInit(body, method));

// The same for a turn of an agent on `plan`, which needs a commit to start from.
const sendTurnJson = async (url, body, plan) =>
  readJson(await fetchFromCommit(url, jsonInit(body, "POST"), plan.repoPath));

export function planActions({
  ui,
  upsertPlan,
  syncActiveBadge,
  syncPoll,
  turnState,
  editDraftFor,
  isEditDraftDirty,
  isBusy,
  render,
  // Reads the plans again as the server has them.
  reread,
  // `issueStandings(plan)` gives where the issue of a number stands (hub-model.js).
  issueStandings,
  onLaunchLane,
  onError,
  onNotice,
}) {
  // Runs `work` with `plan` among `under`, the plans the page shows as being at it.
  async function during(under, plan, work) {
    under.add(plan.id);
    render();
    try {
      await work();
    } catch (error) {
      onError?.(errorText(error));
    } finally {
      under.delete(plan.id);
      render();
    }
  }

  // `updated` is a plan as the server has it now.
  function show(updated) {
    upsertPlan(updated);
    render();
  }

  async function saveEditDraft(plan) {
    const draft = editDraftFor(plan);
    const title = draft.title.trim();
    if (!title) {
      onError?.("Plan title cannot be empty.");

      return;
    }

    await during(ui.savingEdit, plan, async () => {
      // Left out unless it was typed in: it may have changed elsewhere since.
      const typed = (key, value) => (draft[key] === draft.base[key] ? undefined : value);
      const edited = {
        id: plan.id,
        title: typed("title", title),
        goal: typed("goal", draft.goal.trim()),
        labels: typed("labels", parseIssueLabels(draft.labels)),
        document: editedDocument({ was: draft.was, base: draft.base, draft }, title),
        was: draft.was,
      };
      let updated;
      try {
        updated = await sendJson("api/plans/update", edited, "PUT");
      } catch (error) {
        // Refused for a newer plan the page has not read: the form then says so.
        reread();
        throw error;
      }
      ui.editDrafts.delete(plan.id);
      upsertPlan(updated);
      ui.parts.set(plan.id, "plan");
      onNotice?.("Plan saved.");
      render();
    });
  }

  async function updatePlanPatch(planId, patch) {
    try {
      const updated = await sendJson("api/plans/update", { id: planId, ...patch }, "PUT");
      show(updated);

      return updated;
    } catch (error) {
      onError?.(errorText(error));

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

  // Has the planner or the judge (`kind`) take a turn on `plan`, which `ask()` asks for; `taken()`
  // is called once the server took it.
  function startTurn(plan, kind, ask, taken) {
    ui.lastRunKind.set(plan.id, kind);
    ui.turnFrom.set(plan.id, turnState(plan));
    ui.parts.delete(plan.id);

    return during(ui.startingTurn, plan, async () => {
      try {
        const updated = await ask();
        taken();
        show(updated);
      } catch (error) {
        ui.turnFrom.delete(plan.id);
        throw error;
      }
    });
  }

  async function sendTurn(plan, promptText, { split = false } = {}) {
    const text = String(promptText ?? "").trim();
    if (!text || isBusy(plan) || editsHold(plan)) return;

    const turn = {
      id: plan.id,
      prompt: text,
      agent: plan.agent ?? null,
      model: plan.model ?? null,
      split,
    };
    await startTurn(
      plan,
      split ? "split" : "turn",
      () => sendTurnJson("api/plans/turn", turn, plan),
      () => {
        // A button beside the box sends its own words: what is written there stays.
        if ((ui.promptDrafts.get(plan.id) ?? "").trim() === text) ui.promptDrafts.set(plan.id, "");
        ui.editDrafts.delete(plan.id);
      },
    );
  }

  async function triggerJudge(plan) {
    if (!plan.document) {
      onError?.("Draft a plan before requesting a Plan Judge critique.");

      return;
    }

    if (isBusy(plan) || editsHold(plan)) return;

    await startTurn(
      plan,
      "judge",
      () => sendTurnJson("api/plans/judge", { id: plan.id }, plan),
      () => ui.selectedProposals.delete(plan.id),
    );
  }

  async function stopRun(plan) {
    try {
      show(await sendJson("api/plans/stop", { id: plan.id }));
    } catch (error) {
      onError?.(errorText(error));
    }
  }

  async function deletePlan(plan) {
    if (ui.deleting.has(plan.id)) return;

    await during(ui.deleting, plan, async () => {
      await fetchJson(`api/plans?id=${encodeURIComponent(plan.id)}`, { method: "DELETE" });
      ui.deleted.add(plan.id);
      ui.loadEpoch += 1;
      ui.lastJson = null;
      ui.plans = ui.plans.filter((p) => p.id !== plan.id);
      ui.editDrafts.delete(plan.id);
      ui.promptDrafts.delete(plan.id);
      ui.selectedProposals.delete(plan.id);
      syncActiveBadge();
      syncPoll();
      onNotice?.(`Deleted ${planTag(plan.id)}.`);
    });
  }

  // Whether something is under way that saving, publishing, starting or deleting `plan` waits for.
  const handoffBusy = (plan) =>
    ui.deleting.has(plan.id) ||
    ui.exporting.has(plan.id) ||
    ui.publishing.has(plan.id) ||
    ui.launching.has(plan.id) ||
    Boolean(plan.activeRunId);

  async function exportPlanToDocs(plan) {
    if (handoffBusy(plan)) return;

    if (isEditDraftDirty(ui.editDrafts.get(plan.id))) {
      onError?.("Save your plan edits before exporting to docs/plans/.");

      return;
    }

    await during(ui.exporting, plan, async () => {
      const reply = await sendJson("api/plans/export", { id: plan.id });
      onNotice?.(`Saved plan to ${reply.path}`);
    });
  }

  async function publishPlan(
    plan,
    { publishSubIssues = false, createNew = false, launch = false } = {},
  ) {
    if (ui.publishing.has(plan.id) || ui.launching.has(plan.id) || plan.activeRunId) return;
    if (editsHold(plan)) return;

    await during(ui.publishing, plan, async () => {
      const asked = { id: plan.id, publishSubIssues, createNew };
      const reply = await sendJson("api/plans/publish", asked).catch((error) => {
        // Some of its issues may be made all the same, also when its page was left meanwhile.
        reread();
        throw error;
      });
      const updated = reply?.plan ?? plan;
      upsertPlan(updated);
      if (reply?.mode === "comment") {
        onNotice?.(`Posted plan to Issue #${reply.issues[0].number}.`);
      } else if (reply?.issues?.length) {
        onNotice?.(publishedWords(reply.issues));
      }

      render();
      if (!launch) return;

      // One not listed yet was made just now.
      const standingOf = issueStandings(updated);
      const start = planStart(updated, (number) => standingOf(number) ?? "open");
      if (start.issue) await launchIssueLane(updated, start);
      else if (start.why) onNotice?.(`Published, not started: ${start.why}.`);
    });
  }

  // Starts what `planStart` said to: the plan's issue with the whole plan, or a sub-issue with its
  // part of it.
  async function launchIssueLane(plan, { issue, sub }) {
    if (!onLaunchLane || ui.launching.has(plan.id) || editsHold(plan)) return;

    const document = sub ? subIssueDocument(plan, sub) : (plan.document ?? null);
    // A sub-issue without steps is still to be planned.
    const isPlanned = !sub || document.steps.length > 0;
    const labels = sub?.labels?.length ? sub.labels : (plan.labels ?? []);
    await during(ui.launching, plan, () =>
      onLaunchLane({
        repoPath: plan.repoPath,
        lane: ui.launchLane,
        kind: "issue",
        number: issue.number,
        title: issue.title || plan.title,
        body: planDocumentToMarkdown({ document }) || plan.goal || "",
        url: issue.url || "",
        labels,
        approvedPlan: isPlanned ? document : null,
      }),
    );
  }

  return {
    handoffBusy,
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
