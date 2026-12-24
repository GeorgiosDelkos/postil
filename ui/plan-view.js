// A plan as one page of its item: the state on top, what it holds behind an icon each (the
// document, its editor, the judge, the issues, the talk with the planner), and the dock to talk,
// judge and publish.

import { confirmPill, hero, iconButton, peekRow, pill } from "./cockpit-parts.js";
import { el, keepFocus, plainButton, postilCheckbox, webUrl } from "./dom.js";
import { forgetArmed } from "./second-click.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { formatAge, laneLabel, parseIssueLabels } from "./hub.js";
import { carriedEffort, effortAsk, effortView, effortWord, whoRuns } from "./effort.js";
import { itemFrame, linksKey } from "./item-frame.js";
import { fillMarkdown, markdownView } from "./markdown-view.js";
import { openNewSheet } from "./new-sheet.js";
import {
  PLAN_QUICK_ACTIONS,
  formatStepsForEditor,
  hasActivePlanRun,
  isPlanReadyToPublish,
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  planTag,
  primaryPublishedIssue,
  selectedUnpublishedSubIssues,
} from "./plan-helpers.js";
import { effortSelect, modelSelect, picker, selectBox } from "./settings-controls.js";
import { modelReports } from "./settings-requests.js";

const PLAN_POLL_MS = 1200;
const LAUNCH_LANES = ["easy", "middle", "hard"];

async function fetchJson(url, options) {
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

export function planView({
  createDialogEl,
  getSettingsView,
  getMonitoredRepos,
  ensureMonitoredRepos,
  getCurrentRepoRoot,
  // The dock's parts that are the Hub's: the item's own links and the way to anything.
  dockLinks = () => [],
  findButton,
  onActiveChange,
  onPlanCreated = null,
  // Writes it as an issue instead, with what was typed.
  newIssue = null,
  canCreateIssue = () => false,
  onOpenHubIssue,
  onLaunchLane,
  onError,
  onNotice,
}) {
  const ui = {
    // Where the page is drawn, null while no plan is on screen.
    embeddedHost: null,
    embeddedPlanId: null,
    dirtyWhenHidden: false,
    loaded: false,
    plans: [],
    ghAvailable: true,
    lastRunKind: new Map(),
    // What the engineer has open of a plan, by plan: "plan", "edit", "judge", "issues", "talk" or
    // "" for nothing. A plan with no choice shows what it is at (`partOf`).
    parts: new Map(),
    // The plan whose drawer is open over the dock.
    drawerFor: null,
    launchLane: "middle",
    promptDrafts: new Map(),
    editDrafts: new Map(),
    subTitleDrafts: new Map(),
    selectedProposals: new Map(),
    // Counts the changes to what is picked, by plan, so that an older answer undoes nothing.
    proposalSeq: new Map(),
    patchQueues: new Map(),
    savingEdit: new Set(),
    exporting: new Set(),
    publishing: new Set(),
    launching: new Set(),
    startingTurn: new Set(),
    openingIssues: new Set(),
    pollTimer: null,
    refreshing: false,
    refreshAgain: false,
    loadPromise: null,
    loadEpoch: 0,
    modelsSeq: 0,
    // The plans whose level was carried to a model before that model's levels were known.
    effortUnsure: new Set(),
    lastJson: null,
    mainDigest: null,
    // What each plan was before its last turn (`turnState`), and the talk last scrolled to.
    turnFrom: new Map(),
    talkAt: null,
    liveRefs: null,
    dom: null,
  };

  const models = modelReports({
    onChange: () => {
      ui.modelsSeq += 1;
      settleEfforts();
      if (isRendered()) render();
    },
    onError: () => {},
  });

  // Asks for the models of the settings' agents, and for the effort of the planner's.
  function askModels(plan) {
    const settings = getSettingsView?.()?.settings;
    if (!settings) return;

    const { agent } = plannerOf(plan);
    models.request(settings, agent ? effortAsk([{ name: agent, model: plan.model ?? null }]) : {});
  }

  // Another model for `plan`'s planner, which keeps the level picked only when it offers it.
  // Queued with the plan's other changes, so that a level picked just before is not undone.
  function pickModel(plan, agent, model) {
    void queuePlanPatch(plan.id, (latest) => {
      const view = effortView(models.models[agent], model);
      const { effort, unsure } = carriedEffort(latest.effort, view);
      if (unsure) ui.effortUnsure.add(plan.id);
      else ui.effortUnsure.delete(plan.id);

      return { agent, model, effort };
    }).then(settleEfforts);
  }

  // The level picked for `plan`'s planner, null for Auto.
  function pickEffort(plan, agent, effort) {
    void queuePlanPatch(plan.id, () => {
      ui.effortUnsure.delete(plan.id);

      return { agent, effort };
    });
  }

  // Drops each level carried to a model that turned out not to offer it.
  function settleEfforts() {
    for (const id of ui.effortUnsure) {
      void queuePlanPatch(id, (latest) => {
        if (!ui.effortUnsure.has(id)) return null;

        const view = effortView(models.models[plannerOf(latest).agent], latest.model);
        const { effort, unsure } = carriedEffort(latest.effort, view);
        if (unsure) return null;

        ui.effortUnsure.delete(id);

        return effort === (latest.effort ?? null) ? null : { effort };
      });
    }
  }

  function mdOptsFor(plan) {
    const root = getCurrentRepoRoot?.();
    return { files: Boolean(root && plan?.repoPath && plan.repoPath === root) };
  }

  function currentPlan() {
    if (!ui.plans.length) return null;
    return ui.embeddedPlanId ? (ui.plans.find((p) => p.id === ui.embeddedPlanId) ?? null) : null;
  }

  function isRendered() {
    return ui.embeddedHost !== null;
  }

  function syncActiveBadge() {
    onActiveChange?.(hasActivePlanRun(ui.plans));
  }

  function syncPoll() {
    clearTimeout(ui.pollTimer);
    ui.pollTimer = null;
    if (!isRendered()) return;

    if (hasActivePlanRun(ui.plans)) {
      ui.pollTimer = setTimeout(() => void load({ background: true }), PLAN_POLL_MS);
    }
  }

  function upsertPlan(plan) {
    if (!plan?.id) return;

    ui.loadEpoch += 1;
    ui.lastJson = null;
    const idx = ui.plans.findIndex((p) => p.id === plan.id);
    if (idx >= 0) ui.plans[idx] = plan;
    else ui.plans.unshift(plan);
    ui.plans.sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0));
    syncActiveBadge();
    syncPoll();
  }

  async function load({ background = false } = {}) {
    if (ui.refreshing) {
      ui.refreshAgain = true;

      return ui.loadPromise;
    }

    ui.refreshing = true;
    const epochAtStart = ui.loadEpoch;
    const promise = (async () => {
      try {
        const response = await fetch("api/plans");
        const text = await response.text();
        if (!response.ok) throw new Error(text || `Failed to load plans (${response.status})`);

        // Discard stale poll response if a local mutation happened while this GET was in flight.
        if (ui.loadEpoch !== epochAtStart) {
          syncPoll();
          return;
        }

        if (background && text === ui.lastJson) {
          syncPoll();
          return;
        }

        ui.lastJson = text;
        const data = JSON.parse(text);
        ui.plans = Array.isArray(data?.plans) ? data.plans : [];
        ui.ghAvailable = data?.ghAvailable !== false;
        ui.loaded = true;
        syncActiveBadge();
        if (isRendered()) {
          render();
        }

        syncPoll();
      } catch (error) {
        if (!background) onError?.(String(error?.message ?? error));
        // Always reschedule polling after a transient error so active plans keep syncing.
        syncPoll();
      } finally {
        ui.refreshing = false;
        ui.loadPromise = null;
        if (ui.refreshAgain) {
          ui.refreshAgain = false;
          void load({ background: true });
        }
      }
    })();
    ui.loadPromise = promise;

    return promise;
  }

  // What is open of `plan`.
  function partOf(plan) {
    const chosen = ui.parts.get(plan.id);
    if (chosen !== undefined) return chosen;
    if (plan.activeRunId) return "talk";

    // What the last turn came back with: an answer stays to be read, a change is shown.
    const before = ui.turnFrom.get(plan.id);
    if (before && !ui.startingTurn.has(plan.id)) {
      const now = turnState(plan);
      if (now.judge !== before.judge) return "judge";
      if (now.document !== before.document) return "plan";

      return now.subIssues !== before.subIssues ? "issues" : "talk";
    }

    return plan.document || !plan.turns?.length ? "plan" : "talk";
  }

  const turnState = (plan) => ({
    document: JSON.stringify(plan.document ?? null),
    subIssues: JSON.stringify(plan.subIssues ?? []),
    judge: JSON.stringify(plan.judge ?? null),
  });

  // Whether the judge's word is still the last one: a plan written again since has no verdict.
  function isJudged(plan) {
    const last = (plan.turns ?? []).findLast((turn) => turn.role !== "user" && !turn.error);
    return Boolean(plan.judge) && last?.role !== "planner";
  }

  function showPart(plan, key) {
    ui.parts.set(plan.id, key ?? "");
    render();
  }

  function initialEditDraft(plan) {
    const doc = plan.document ?? {
      summary: "",
      approach: "",
      steps: [],
      invariants: [],
      risks: [],
      tests: [],
    };
    return {
      title: plan.title,
      goal: plan.goal ?? "",
      labels: (plan.labels ?? []).join(", "),
      summary: doc.summary ?? "",
      approach: doc.approach ?? "",
      steps: formatStepsForEditor(doc.steps),
      invariants: (doc.invariants ?? []).join("\n"),
      risks: (doc.risks ?? []).join("\n"),
      tests: (doc.tests ?? []).join("\n"),
    };
  }

  function editDraftFor(plan) {
    const now = initialEditDraft(plan);
    const kept = ui.editDrafts.get(plan.id);
    // One nothing was typed in follows the plan, which the planner may have changed since.
    if (kept && (isEditDraftDirty(kept) || !differs(kept.base, now))) return kept;

    // `base` is the plan as it was when the draft was begun.
    const draft = { ...now, base: now };
    ui.editDrafts.set(plan.id, draft);

    return draft;
  }

  const differs = (base, draft) => Object.keys(base).some((key) => draft[key] !== base[key]);

  function isEditDraftDirty(draft) {
    return Boolean(draft) && differs(draft.base, draft);
  }

  function proposalSetFor(plan) {
    let set = ui.selectedProposals.get(plan.id);
    if (!set) {
      set = new Set(plan.acceptedProposals ?? []);
      ui.selectedProposals.set(plan.id, set);
    }
    return set;
  }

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

  function buildIssues(plan) {
    const box = el("div", "plan-issues");
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    for (const issue of plan.publishedIssues ?? []) {
      const row = el("div", "row-line tone-done");
      const end = el("span", "row-end");
      if (issue.role) end.append(el("span", "", issue.role));
      if (onOpenHubIssue) {
        const open = () => onOpenHubIssue(plan.repoPath, issue.number);
        end.append(iconButton("arrowRight", `Open #${issue.number} here`, open));
      }

      if (webUrl(issue.url)) end.append(linkButton(issue.url, `Open #${issue.number} on GitHub`));
      const name = el("span", "row-name", `#${issue.number} ${issue.title}`);
      row.append(uiIcon("issue"), name, end);
      box.append(row);
    }

    for (const sub of plan.subIssues ?? []) box.append(buildSubIssue(plan, sub));

    const tools = el("div", "plan-tools");
    const add = pill("Add one", () => void addSubIssue(plan), {
      icon: "plus",
      disabled: Boolean(plan.activeRunId),
      key: "sub-add",
    });
    const split = pill(
      "Let the planner split it",
      () => void sendTurn(plan, PLAN_QUICK_ACTIONS[2].prompt, { split: true }),
      { icon: "sparkles", disabled: busy, key: "sub-split" },
    );
    split.title = "One issue per pull request, instead of one for all of it";
    tools.append(add, split);
    box.append(tools);

    return box;
  }

  function linkButton(url, label) {
    const link = el("a", "icon-button");
    link.href = webUrl(url);
    link.rel = "noopener noreferrer";
    link.title = label;
    link.setAttribute("aria-label", label);
    link.append(uiIcon("externalLink"));

    return link;
  }

  function addSubIssue(plan) {
    return queuePlanPatch(plan.id, (latest) => {
      const latestSubs = latest.subIssues ?? [];
      const maxNum = latestSubs.reduce((max, s) => {
        const m = /^S(\d+)$/.exec(s.id ?? "");
        return m ? Math.max(max, Number(m[1])) : max;
      }, 0);
      const added = {
        id: `S${maxNum + 1}`,
        title: `Sub-task ${maxNum + 1}`,
        summary: "",
        steps: [],
        labels: [...(latest.labels ?? [])],
        dependsOn: [],
        included: true,
      };

      return { subIssues: [...latestSubs, added] };
    });
  }

  function buildSubIssue(plan, sub) {
    const row = el("div", `row-line plan-subissue-row${sub.included === false ? " is-off" : ""}`);
    const check = postilCheckbox({
      checked: sub.included !== false,
      disabled: Boolean(sub.issueNumber) || Boolean(plan.activeRunId),
      ariaLabel: `Include sub-issue ${sub.title}`,
      onChange: (checked) => {
        void queuePlanPatch(plan.id, (latest) => ({
          subIssues: (latest.subIssues ?? []).map((s) =>
            s.id === sub.id ? { ...s, included: checked } : s,
          ),
        }));
      },
    });
    const draftKey = `${plan.id}:${sub.id}`;
    const title = el("input", "field plan-subissue-title-input");
    title.type = "text";
    title.value = ui.subTitleDrafts.get(draftKey) ?? sub.title;
    title.disabled = Boolean(sub.issueNumber);
    title.setAttribute("aria-label", `Title of sub-issue ${sub.id}`);
    title.dataset.focusKey = `plan-sub-title:${plan.id}:${sub.id}`;
    title.addEventListener("input", () => {
      ui.subTitleDrafts.set(draftKey, title.value);
    });
    title.addEventListener("change", () => {
      const trimmed = title.value.trim();
      ui.subTitleDrafts.delete(draftKey);
      if (!trimmed || trimmed === sub.title) return;

      void queuePlanPatch(plan.id, (latest) => ({
        subIssues: (latest.subIssues ?? []).map((s) =>
          s.id === sub.id ? { ...s, title: trimmed } : s,
        ),
      }));
    });
    const after = sub.dependsOn?.length ? `After ${sub.dependsOn.join(", ")}` : "";
    const text = el("div", "row-text");
    text.append(title);
    const said = [after, sub.summary].filter(Boolean).join(" · ");
    if (said) text.append(el("span", "plan-subissue-summary", said));
    const end = el("span", "row-end");
    end.append(el("span", "num", sub.id));
    if (sub.issueNumber && webUrl(sub.issueUrl)) {
      end.append(linkButton(sub.issueUrl, `Open #${sub.issueNumber} on GitHub`));
    } else {
      const remove = () => {
        ui.subTitleDrafts.delete(draftKey);
        void queuePlanPatch(plan.id, (latest) => ({
          subIssues: (latest.subIssues ?? []).filter((s) => s.id !== sub.id),
        }));
      };
      end.append(iconButton("close", `Remove ${sub.title}`, remove));
    }

    row.append(check, text, end);

    return row;
  }

  function pickProposal(plan, proposal, selected, checked) {
    if (checked) selected.add(proposal.id);
    else selected.delete(proposal.id);

    const seq = (ui.proposalSeq.get(plan.id) ?? 0) + 1;
    ui.proposalSeq.set(plan.id, seq);
    void queuePlanPatch(plan.id, (latest) => {
      const next = new Set(latest.acceptedProposals ?? []);
      if (checked) next.add(proposal.id);
      else next.delete(proposal.id);
      return { acceptedProposals: [...next] };
    }).then((updated) => {
      // Only the latest answer says what is picked now.
      if (ui.proposalSeq.get(plan.id) !== seq) return;
      if (updated) {
        ui.selectedProposals.set(plan.id, new Set(updated.acceptedProposals ?? []));
      } else {
        ui.selectedProposals.delete(plan.id);
        ui.mainDigest = null;
        render();
      }
    });
  }

  function buildJudge(plan) {
    const { judge } = plan;
    const box = el("div", "plan-judge");
    const mdOpts = mdOptsFor(plan);
    if (judge.critique) box.append(markdownView(judge.critique, "hub-prose", mdOpts));
    if (!judge.proposals?.length) return box;

    const selected = proposalSetFor(plan);
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    const apply = pill(
      "Put the picked ones in the plan",
      () => {
        const chosen = judge.proposals.filter((p) => selected.has(p.id));
        if (!chosen.length) return;

        const lines = chosen.map((p) => `- ${p.id} (${p.priority}): ${p.title} — ${p.detail}`);
        const intro = "Incorporate these selected Plan Judge proposals into the Plan Document:";
        void sendTurn(plan, `${intro}\n\n${lines.join("\n")}`);
      },
      { icon: "plan", disabled: busy || selected.size === 0, key: "judge-apply" },
    );
    for (const proposal of judge.proposals) {
      const row = el("label", "row-line");
      const check = postilCheckbox({
        checked: selected.has(proposal.id),
        disabled: Boolean(plan.activeRunId),
        ariaLabel: `Select proposal ${proposal.id}: ${proposal.title}`,
        onChange: (checked) => {
          pickProposal(plan, proposal, selected, checked);
          apply.disabled = busy || selected.size === 0;
        },
      });
      const text = el("div", "row-text");
      text.append(
        el("strong", "row-name", proposal.title),
        markdownView(proposal.detail, "md-soft", mdOpts),
      );
      row.append(check, text, el("span", "num", proposal.priority));
      box.append(row);
    }

    const tools = el("div", "plan-tools");
    tools.append(apply);
    box.append(tools);

    return box;
  }

  function buildEditor(plan) {
    const draft = editDraftFor(plan);
    const form = el("div", "plan-edit-card");
    const field = (label, key, rows, hint) => {
      const wrap = el("label", "plan-edit-field");
      wrap.append(el("span", "hub-subhead", label));
      const input = el(rows ? "textarea" : "input", "field");
      if (rows) input.rows = rows;
      else input.type = "text";
      input.value = draft[key];
      input.placeholder = hint;
      input.dataset.focusKey = `plan-edit:${plan.id}:${key}`;
      input.addEventListener("input", () => {
        draft[key] = input.value;
      });
      wrap.append(input);

      return wrap;
    };
    form.append(
      field("Title", "title", 0, "Short and clear"),
      field("Labels", "labels", 0, "enhancement, ui"),
      field("Goal", "goal", 2, "The problem, or what to reach"),
      field("Summary", "summary", 2, "The plan in a sentence or two"),
      field("Approach", "approach", 4, "How, and the choices that matter"),
      field("Steps, one per line", "steps", 5, "src/plans.rs — Add PlanManager persistence"),
      field("Must stay true, one per line", "invariants", 3, "Stays read-only"),
      field("Risks, one per line", "risks", 3, "What could go wrong"),
      field("Tests, one per line", "tests", 3, "cargo test --locked"),
    );

    return form;
  }

  // What there is of a plan before its first draft: the three ways to one.
  function buildStart(plan) {
    const cards = el("div", "lane-cards is-three");
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    const card = (icon, name, says, run, disabled) => {
      const button = plainButton("lane-card");
      button.disabled = disabled;
      const path = el("span", "lane-path");
      const step = el("span", "lane-step");
      step.append(uiIcon(icon));
      path.append(step);
      button.append(path, el("strong", "lane-name", name), el("span", "lane-says", says));
      button.addEventListener("click", run);

      return button;
    };
    const ask = (index) => () => void sendTurn(plan, PLAN_QUICK_ACTIONS[index].prompt);
    cards.append(
      card("sparkles", "Draft it", "The planner reads the code", ask(0), busy),
      card("ask", "Ask me first", "Questions before a plan", ask(1), busy),
      card("note", "Write it", "By hand", () => showPart(plan, "edit"), false),
    );

    return cards;
  }

  function buildTalk(plan) {
    const box = el("div", "plan-talk");
    for (const turn of plan.turns ?? []) {
      const bubble = el("article", `plan-turn role-${turn.role}`);
      const who = { user: "You", judge: "Judge" }[turn.role] ?? "Planner";
      const head = el("div", "plan-turn-head");
      const logo = turn.role === "user" ? null : agentLogoIcon(turn.agent);
      if (logo) head.append(logo);
      head.append(el("strong", "", who));
      if (turn.role !== "user" && turn.agent) {
        head.append(el("span", "plan-turn-ran", whoRuns(turn.agent, turn.model, turn.effort)));
      }

      head.append(el("span", "row-end", formatAge(turn.createdAt)));
      bubble.append(head);
      if (turn.effort?.notice) bubble.append(el("div", "plan-turn-notice", turn.effort.notice));
      const said = turn.role === "user" ? turn.prompt : turn.reply;
      if (said) bubble.append(markdownView(said, "hub-prose", mdOptsFor(plan)));
      if (turn.error) bubble.append(el("div", "plan-turn-error", turn.error));
      box.append(bubble);
    }

    if (plan.activeRunId) {
      const replyEl = el("div", "run-message hub-prose plan-turn");
      replyEl.hidden = !plan.live?.reply;
      if (plan.live?.reply) fillMarkdown(replyEl, plan.live.reply, mdOptsFor(plan));
      box.append(replyEl);
      ui.liveRefs.replyEl = replyEl;
    }

    if (plan.document && !plan.activeRunId && !ui.startingTurn.has(plan.id)) {
      const asks = el("div", "plan-tools");
      for (const [index, label, icon] of [
        [1, "Ask me first", "ask"],
        [3, "Tighten the tests", "check"],
        [0, "Draft it again", "sparkles"],
      ]) {
        const { prompt } = PLAN_QUICK_ACTIONS[index];
        const key = `plan-ask:${index}`;
        const button = pill(label, () => void sendTurn(plan, prompt), { icon, key });
        button.title = prompt;
        asks.append(button);
      }
      box.append(asks);
    }

    if (!box.firstChild) box.append(el("p", "hub-doc-empty", "Nothing said yet."));

    return box;
  }

  function peeksOf(plan) {
    const subs = (plan.subIssues ?? []).length + (plan.publishedIssues ?? []).length;
    const draw = () =>
      plan.document
        ? markdownView(planDocumentToMarkdown(plan), "hub-prose plan-preview", mdOptsFor(plan))
        : buildStart(plan);
    return [
      { key: "plan", icon: "plan", label: "The plan", bare: !plan.document, draw },
      { key: "edit", icon: "note", label: "Edit the plan", draw: () => buildEditor(plan) },
      plan.judge && {
        key: "judge",
        icon: "scale",
        label: "What the judge says",
        draw: () => buildJudge(plan),
      },
      { key: "issues", icon: "issue", label: "Issues", count: subs, draw: () => buildIssues(plan) },
      {
        key: "talk",
        icon: "ask",
        label: "Talk with the planner",
        count: (plan.turns ?? []).length,
        draw: () => buildTalk(plan),
      },
    ].filter(Boolean);
  }

  // The agent that plans: the plan's own, or the one the settings lead to.
  function plannerOf(plan) {
    const settings = getSettingsView?.()?.settings;
    const enabled = settings?.enabledAgents ?? [];
    const fallback = settings?.modelTiers?.frontier?.[0]?.name ?? settings?.agent?.name;

    return { agent: plan.agent || fallback || enabled[0] || "", enabled };
  }

  function buildHead(plan) {
    const { agent } = plannerOf(plan);
    const source = plan.sourceIssue;
    const steps = plan.document?.steps?.length ?? 0;
    const sub = [
      planTag(plan.id),
      steps > 0 && `${steps} step${steps === 1 ? "" : "s"}`,
      source && sourceLink(source),
      ...(plan.labels ?? []).slice(0, 3),
    ];
    const state = plan.activeRunId
      ? { tone: "work", title: liveTitle(plan), busy: true, agent }
      : plan.lastError
        ? { tone: "fail", icon: "alertCircle", title: "The planner stopped" }
        : plan.publishedIssues?.length
          ? { tone: "done", title: `Published as #${primaryPublishedIssue(plan)?.number ?? ""}` }
          : isJudged(plan) && plan.judge.verdict !== "approve"
            ? { tone: "you", icon: "scale", title: "The judge asks for changes" }
            : isPlanReadyToPublish(plan)
              ? { tone: "you", title: "The plan is ready" }
              : { tone: "rest", title: "No plan yet" };
    const end = [];
    if (plan.lastError && !plan.activeRunId) {
      const lastKind = ui.lastRunKind.get(plan.id) ?? "turn";
      const last = (plan.turns ?? []).findLast((turn) => turn.role === "user");
      if (lastKind === "judge" || last?.prompt) {
        const retry = () => {
          if (lastKind === "judge") void triggerJudge(plan);
          else void sendTurn(plan, last.prompt, { split: lastKind === "split" });
        };
        const disabled = ui.startingTurn.has(plan.id);
        end.push(
          pill("Retry", retry, { tone: "magenta", icon: "refresh", key: "plan-retry", disabled }),
        );
      }
    }

    const head = hero({ icon: "plan", ...state, sub, end });
    head.classList.add("runs-detail-title-group");
    if (plan.goal) head.title = plan.goal;

    return head;
  }

  function sourceLink(source) {
    const words = `for #${source.number}`;
    if (!webUrl(source.url)) return words;

    const link = el("a", "md-link", words);
    link.href = webUrl(source.url);
    link.rel = "noopener noreferrer";
    link.title = `${source.title ?? words} · open on GitHub`;

    return link;
  }

  const liveTitle = (plan) =>
    plan.live?.activity ||
    (plan.activeRole === "judge" ? "The judge reads it" : "Reading the code");

  // Who plans, how much care the work gets once it starts, and what is rarely wanted.
  function buildDrawer(plan) {
    const { agent, enabled } = plannerOf(plan);
    const nodes = [];
    if (agent) {
      const choices = enabled.includes(agent) ? enabled : [agent, ...enabled];
      const controls = el("div", "hub-wb-stage-controls plan-agent-controls");
      const agentSelect = selectBox(
        `plan-agent-${plan.id}`,
        "Planner agent",
        choices.map((name) => [name, name]),
        agent,
        (next) => void queuePlanPatch(plan.id, () => ({ agent: next, model: null, effort: null })),
      );
      const agentCell = el("span", "slot-agent");
      const logo = agentLogoIcon(agent);
      if (logo) agentCell.append(logo);
      agentCell.append(picker(agentSelect));
      const modelCell = modelSelect(
        `plan-model-${plan.id}`,
        { name: agent, model: plan.model ?? null },
        models.models[agent],
        (next) => pickModel(plan, agent, next),
      );
      const effortCell = effortSelect(
        `plan-effort-${plan.id}`,
        { name: agent, model: plan.model ?? null, effort: plan.effort ?? null },
        models.models[agent],
        effortWord(getSettingsView?.()?.settings, "plan"),
        (effort) => pickEffort(plan, agent, effort),
        { of: "the planner" },
      );
      controls.append(agentCell, modelCell, effortCell);
      nodes.push(controls);
    }

    const lanes = el("div", "mode-pills");
    lanes.setAttribute("role", "group");
    lanes.setAttribute("aria-label", "Lane");
    for (const lane of LAUNCH_LANES) {
      const choose = () => {
        ui.launchLane = lane;
        render();
      };
      const button = pill(laneLabel(lane), choose, { key: `plan-lane:${lane}` });
      button.title = `Start in the ${laneLabel(lane)} Lane, with this plan`;
      button.setAttribute("aria-pressed", String(ui.launchLane === lane));
      lanes.append(button);
    }

    const saving = ui.exporting.has(plan.id);
    const save = pill(saving ? "Saving…" : "Save to docs", () => void exportPlanToDocs(plan), {
      disabled: handoffBusy(plan) || !isPlanReadyToPublish(plan),
      key: "plan-export",
    });
    save.title = "Save it as Markdown in docs/plans/ of the repository";
    const remove = confirmPill("Delete", () => void deletePlan(plan), {
      icon: "trash",
      disabled: Boolean(plan.activeRunId),
      key: `plan-delete:${plan.id}`,
      ...confirmOf.planDelete(plan.repoPath, plan.id),
    });
    nodes.push(lanes, save, remove);

    return nodes;
  }

  const handoffBusy = (plan) =>
    ui.exporting.has(plan.id) ||
    ui.publishing.has(plan.id) ||
    ui.launching.has(plan.id) ||
    Boolean(plan.activeRunId);

  function mainAct(label, icon, run, options = {}) {
    const button = pill(label, run, { main: true, icon, key: "dock-main", ...options });
    button.classList.add("dock-main");
    return button;
  }

  function buildActs(plan) {
    if (plan.activeRunId) {
      // Asks once more, as every Stop of a run does (issue #364).
      const stop = confirmPill("Stop", () => void stopRun(plan), {
        ...confirmOf.planStop(plan.repoPath, plan.id),
        key: "dock-main",
      });
      stop.classList.add("dock-main", "stop", "tone-fail");

      return [stop];
    }

    if (partOf(plan) === "edit") {
      const saving = ui.savingEdit.has(plan.id);
      const cancel = () => {
        ui.editDrafts.delete(plan.id);
        showPart(plan, "plan");
      };
      const save = () => void saveEditDraft(plan);

      return [
        pill("Cancel", cancel, { key: "plan-cancel" }),
        mainAct(saving ? "Saving…" : "Save", "check", save, { disabled: saving }),
      ];
    }

    if (!plan.document) {
      const starting = ui.startingTurn.has(plan.id);
      const draft = () => void sendTurn(plan, PLAN_QUICK_ACTIONS[0].prompt);

      return [mainAct("Draft it", "sparkles", draft, { disabled: starting })];
    }

    const ready = isPlanReadyToPublish(plan);
    const busy = handoffBusy(plan);
    const subs = selectedUnpublishedSubIssues(plan);
    const published = plan.publishedIssues ?? [];
    const hasParent = published.some((issue) => issue.role === "parent");
    const hasSingle = published.some((issue) => issue.role === "issue");
    const needsParent = !hasParent && (plan.subIssues ?? []).some((s) => s.included !== false);
    const split = subs.length > 0 || needsParent;
    const done = !split && (hasParent || hasSingle);
    const count = subs.length + (needsParent ? 1 : 0);
    const label = split
      ? `Publish ${count} issue${count === 1 ? "" : "s"}`
      : plan.sourceIssue
        ? `Post to #${plan.sourceIssue.number}`
        : done
          ? "Published"
          : "Publish";
    const target = primaryPublishedIssue(plan);
    const why = !ready
      ? "The plan needs a summary, and an approach or steps"
      : ui.ghAvailable
        ? null
        : "Install and sign in to the GitHub CLI (gh) first";
    const publish = pill(
      ui.publishing.has(plan.id) ? "Publishing…" : label,
      () => void publishPlan(plan, { publishSubIssues: split }),
      {
        key: "plan-publish",
        disabled: busy || !ready || !ui.ghAvailable || (done && !plan.sourceIssue),
      },
    );
    publish.title = why ?? (done ? "It is on GitHub" : label);
    const start = mainAct(
      ui.launching.has(plan.id) ? "Starting…" : target ? "Start" : "Publish and start",
      "play",
      () => {
        if (target) void launchIssueLane(plan, target);
        else void publishPlan(plan, { publishSubIssues: split, launch: true });
      },
      { disabled: busy || !ready || (!target && !ui.ghAvailable) },
    );
    start.title = (target && ready ? null : why) ?? `In the ${laneLabel(ui.launchLane)} Lane`;

    return [publish, start];
  }

  function drawDock(plan) {
    const { dom } = ui;
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);

    // Who is at it: the run's role once it has one, and until then the one just asked.
    const asked = plan.activeRunId ? plan.activeRole : ui.lastRunKind.get(plan.id);
    const atIt = asked === "judge" ? "judge" : "planner";
    const judge = iconButton("scale", "Ask the judge", () => void triggerJudge(plan), {
      key: "plan-judge",
      disabled: busy || !isPlanReadyToPublish(plan),
    });
    const open = ui.drawerFor === plan.id;
    const more = iconButton(
      "sliders",
      "Planner, lane and more",
      () => {
        ui.drawerFor = open ? null : plan.id;
        render();
      },
      { key: "plan-more" },
    );
    more.setAttribute("aria-expanded", String(open));
    dom.tools.replaceChildren(...dockLinks(), judge, more);
    dom.acts.replaceChildren(...buildActs(plan));
    dom.drawer.replaceChildren(...(open ? buildDrawer(plan) : []));
    dom.drawer.hidden = !open;
    dom.drawSay({
      key: `plan:${plan.id}`,
      focusKey: `plan-prompt:${plan.id}`,
      placeholder: busy ? `The ${atIt} is at it…` : "Tell the planner",
      label: "Tell the planner",
      value: ui.promptDrafts.get(plan.id) ?? "",
      disabled: busy,
      write: (text) => ui.promptDrafts.set(plan.id, text),
      send: { label: "Send", busy, run: (text) => void sendTurn(plan, text) },
    });
  }

  function renderMain() {
    if (!isRendered() || !ui.dom) return;

    const { dom } = ui;
    const plan = currentPlan();
    // Another plan, or none: what was armed in the one left is not armed here.
    if ((plan?.id ?? null) !== ui.armedFor) {
      ui.armedFor = plan?.id ?? null;
      forgetArmed();
    }

    if (!plan) {
      ui.mainDigest = null;
      ui.liveRefs = null;
      const title = !ui.loaded || ui.refreshing ? "Reading the plan…" : "This plan is gone";
      dom.detailHeader.replaceChildren(hero({ tone: "rest", icon: "plan", title }));
      dom.detailBody.replaceChildren();
      dom.tools.replaceChildren(...dockLinks());
      dom.acts.replaceChildren();
      dom.drawer.hidden = true;
      dom.drawFind();

      return;
    }

    askModels(plan);

    // Without what streams, so that a poll writes the reply in place and leaves the rest alone.
    const { live: _live, ...structuralPlan } = plan;
    const digest = JSON.stringify([
      structuralPlan,
      partOf(plan),
      linksKey(dockLinks()),
      ui.drawerFor,
      ui.launchLane,
      ui.ghAvailable,
      ui.savingEdit.has(plan.id),
      ui.exporting.has(plan.id),
      ui.publishing.has(plan.id),
      ui.launching.has(plan.id),
      ui.startingTurn.has(plan.id),
      [...(ui.selectedProposals.get(plan.id) ?? [])],
      ui.modelsSeq,
      plannerOf(plan),
      effortWord(getSettingsView?.()?.settings, "plan"),
      mdOptsFor(plan).files,
    ]);
    if (digest === ui.mainDigest) {
      const refs = ui.liveRefs;
      if (refs?.planId !== plan.id) return;

      refs.titleEl.textContent = liveTitle(plan);
      if (refs.replyEl && plan.live?.reply) {
        refs.replyEl.hidden = false;
        fillMarkdown(refs.replyEl, plan.live.reply, mdOptsFor(plan));
      }

      return;
    }

    ui.mainDigest = digest;
    const scroll = ui.lastMainPlanId === plan.id ? dom.detailBody.scrollTop : 0;
    ui.lastMainPlanId = plan.id;
    keepFocus(dom.shell, () => {
      const head = buildHead(plan);
      ui.liveRefs = plan.activeRunId
        ? { planId: plan.id, titleEl: head.querySelector(".hub-pane-title"), replyEl: null }
        : null;
      dom.detailHeader.replaceChildren(head);
      const parts = peekRow(peeksOf(plan), partOf(plan), (key) => showPart(plan, key));
      if (plan.lastError) parts.unshift(el("div", "hub-banner tone-error", plan.lastError));
      dom.detailBody.replaceChildren(...parts);
      drawDock(plan);
    });
    dom.detailBody.scrollTop = scroll;

    // The talk goes on at its end: a new turn is brought into view.
    const talk = partOf(plan) === "talk" ? `${plan.id}:${plan.turns?.length ?? 0}` : null;
    if (talk && talk !== ui.talkAt) {
      dom.detailBody.querySelector(".plan-turn:last-of-type")?.scrollIntoView({ block: "start" });
    }

    ui.talkAt = talk;
  }

  function render() {
    renderMain();
  }

  // `typed` is what the new issue's sheet held, when the engineer changed their mind there.
  async function openCreateDialog(typed = {}) {
    if (!createDialogEl || ui.openingCreate) return;
    ui.openingCreate = true;
    try {
      await ensureMonitoredRepos?.();
      const repos = (getMonitoredRepos?.() ?? []).filter((r) => r.exists !== false);
      if (!repos.length) {
        onError?.("Add at least one monitored repository in Hub before starting a plan.");
        return;
      }

      const currentRoot = getCurrentRepoRoot?.();
      const initialRepo =
        repos.find((r) => r.path === typed.repo)?.path ||
        (currentRoot && repos.find((r) => r.path === currentRoot)?.path) ||
        repos[0].path;
      openNewSheet({
        dialog: createDialogEl,
        kind: "plan",
        repos,
        ...typed,
        repo: initialRepo,
        switchKind: canCreateIssue() ? newIssue : null,
        async create({ repo, title, body, labels, start }) {
          const goal = body.trim();
          const created = await fetchJson("api/plans", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              repoPath: repo,
              repoName: repos.find((r) => r.path === repo)?.name ?? "",
              title,
              goal,
              labels,
            }),
          });
          upsertPlan(created);
          onPlanCreated?.(created);
          render();
          const { prompt } = PLAN_QUICK_ACTIONS[0];
          if (start) void sendTurn(created, goal ? `${goal}\n\n${prompt}` : prompt);
        },
      });
    } finally {
      ui.openingCreate = false;
    }
  }

  async function openForIssue(item) {
    if (!item?.repoPath) return;

    const issueKey = `${item.repoPath}#${item.number}`;
    if (ui.openingIssues.has(issueKey)) return;

    ui.openingIssues.add(issueKey);
    try {
      for (let attempt = 0; attempt < 2 && !ui.loaded; attempt += 1) {
        await load({ background: false });
      }

      if (!ui.loaded) {
        onError?.(
          "Could not load existing planning sessions. Try again before creating a new plan.",
        );

        return;
      }

      const existing = ui.plans.find(
        (p) => p.repoPath === item.repoPath && p.sourceIssue?.number === item.number,
      );
      if (existing) {
        render();

        return existing;
      }

      const created = await fetchJson("api/plans", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          repoPath: item.repoPath,
          repoName: item.repoName ?? "",
          title: item.title || `Issue #${item.number}`,
          goal: item.body || "",
          labels: item.labels ?? [],
          sourceIssue: {
            number: item.number,
            title: item.title || `Issue #${item.number}`,
            url: item.url || "",
            role: "source",
          },
        }),
      });
      upsertPlan(created);
      render();

      return created;
    } catch (error) {
      onError?.(String(error?.message ?? error));

      return null;
    } finally {
      ui.openingIssues.delete(issueKey);
    }
  }

  function mountEmbedded(hostEl, planId) {
    if (!hostEl) return;

    const hostChanged = ui.embeddedHost !== hostEl || ui.dom?.shell.parentElement !== hostEl;
    ui.embeddedHost = hostEl;
    if (hostChanged) ui.dom = itemFrame(hostEl, { findButton });
    if (hostChanged || planId !== ui.embeddedPlanId) {
      ui.embeddedPlanId = planId;
      ui.mainDigest = null;
    }

    render();
    if (!ui.loaded || ui.dirtyWhenHidden) {
      ui.dirtyWhenHidden = false;
      void load({ background: ui.loaded });
    } else if (ui.pollTimer === null) {
      // Not one that waits already: the Hub mounts this again with each of its redraws, many a
      // second while an agent works, and a poll put off each time would never come.
      syncPoll();
    }
  }

  function unmountEmbedded() {
    if (!ui.embeddedHost) return;

    // Read and left: the plan opens on itself the next time.
    for (const plan of ui.plans) if (!plan.activeRunId) ui.turnFrom.delete(plan.id);
    ui.embeddedHost = null;
    ui.embeddedPlanId = null;
    ui.mainDigest = null;
    ui.liveRefs = null;
    ui.dom?.shell.remove();
    ui.dom = null;
    clearTimeout(ui.pollTimer);
    ui.pollTimer = null;
  }

  // Each plan with something written and not saved, and the sub-issue when its title is it.
  function* draftTargets() {
    for (const [planId, draft] of ui.editDrafts) {
      const known = ui.plans.some((p) => p.id === planId);
      if (known && isEditDraftDirty(draft)) yield { planId, part: "edit" };
    }
    for (const [planId, text] of ui.promptDrafts) {
      if (String(text ?? "").trim() && ui.plans.some((p) => p.id === planId)) {
        yield { planId, part: null };
      }
    }
    for (const [key, text] of ui.subTitleDrafts) {
      const sep = key.indexOf(":");
      if (sep < 0) continue;

      const planId = key.slice(0, sep);
      const subId = key.slice(sep + 1);
      const sub = ui.plans.find((p) => p.id === planId)?.subIssues?.find((s) => s.id === subId);
      if (sub && String(text ?? "").trim() !== sub.title) yield { planId, part: "issues", subId };
    }
  }

  const draftTarget = () => draftTargets().next().value ?? null;

  const draftTargetPlanId = () => draftTarget()?.planId ?? null;

  return {
    mountEmbedded,
    unmountEmbedded,
    isEmbedded: () => ui.embeddedHost !== null,
    // Closes what is open over the dock, and whether anything was.
    closeDrawer() {
      if (!ui.dom || ui.dom.drawer.hidden) return false;

      ui.drawerFor = null;
      render();

      return true;
    },
    draftTargetPlanId,
    draftPlanIds: () => [...draftTargets()].map(({ planId }) => planId),
    openCreateDialog,
    openForIssue,
    sessions: () => ui.plans,
    findForIssue(repoPath, number) {
      return (
        ui.plans.find((p) => p.repoPath === repoPath && p.sourceIssue?.number === number) ?? null
      );
    },
    changed() {
      if (isRendered() || hasActivePlanRun(ui.plans)) {
        void load({ background: true });
      } else {
        ui.dirtyWhenHidden = true;
      }
    },
    loadBackground() {
      if (!ui.loaded) void load({ background: true });
    },
    invalidateModels() {
      models.reset();
      ui.modelsSeq += 1;
      if (isRendered()) render();
    },
    hasDraft: () => draftTargetPlanId() !== null,
    // Brings what is written and not saved in view, the cursor in it. The Hub has its plan open.
    revealDraft() {
      const target = draftTarget();
      if (!target) return;

      const { planId, part, subId } = target;
      // Chosen first: a plan not on screen yet opens on it.
      if (part) ui.parts.set(planId, part);
      if (!ui.dom) return;

      render();
      const find = {
        edit: ".plan-edit-card input, .plan-edit-card textarea",
        issues: `[data-focus-key="${CSS.escape(`plan-sub-title:${planId}:${subId}`)}"]`,
      };
      ui.dom.shell.querySelector(find[part] ?? ".dock-say textarea")?.focus();
    },
  };
}
