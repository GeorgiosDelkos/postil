// Hub Planning Mode: embedded inside the Unified Hub workbench with the editorial Plan Document
// (Preview / Edit, Judge Critique, optional Sub-Issues) and collapsible right-hand Planner Thread.

import { attachDictation } from "./dictation.js";
import { openCreatePlanModal } from "./plan-dialogs.js";
import {
  actOnSecondClick,
  agentLogoIcon,
  el,
  isComposing,
  keepFocus,
  postilCheckbox,
  uiIcon,
  webUrl,
} from "./dom.js";
import { formatAge, laneLabel, parseIssueLabels } from "./hub.js";
import { fillMarkdown, markdownView } from "./markdown-view.js";
import {
  PLAN_QUICK_ACTIONS,
  PLAN_STATUS_TABS,
  countPlansByStatus,
  filterPlans,
  formatStepsForEditor,
  groupPlansByRepo,
  hasActivePlanRun,
  isPlanReadyToPublish,
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  planStatusLabel,
  planStatusTone,
  primaryPublishedIssue,
  selectedUnpublishedSubIssues,
} from "./plan-helpers.js";
import { modelReports, modelSelect, picker, selectBox } from "./settings-controls.js";

const PLAN_POLL_MS = 1200;
const PLAN_THREAD_OPEN_KEY = "postil.planThreadOpen";
const LAUNCH_LANES = ["easy", "middle", "hard"];

function readThreadOpen() {
  try {
    return localStorage.getItem(PLAN_THREAD_OPEN_KEY) !== "false";
  } catch {
    return true;
  }
}

function saveThreadOpen(open) {
  try {
    localStorage.setItem(PLAN_THREAD_OPEN_KEY, String(open));
  } catch {
    // Ignore storage errors.
  }
}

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
  viewEl,
  sidebarEl,
  createDialogEl,
  getSettingsView,
  getMonitoredRepos,
  ensureMonitoredRepos,
  getCurrentRepoRoot,
  getPendingGates = () => [],
  onGateDecision = null,
  onOpenGateInWork = null,
  onActiveChange,
  onPlanCreated = null,
  onOpenHubIssue,
  onLaunchLane,
  onError,
  onNotice,
}) {
  const ui = {
    shown: false,
    // Non-null when `ui.dom.shell` is mounted inside the Unified Hub's Right Stage Workbench.
    embeddedHost: null,
    embeddedPlanId: null,
    dirtyWhenHidden: false,
    loaded: false,
    plans: [],
    ghAvailable: true,
    selectedId: null,
    selectedGateId: null,
    gateDrafts: new Map(),
    gateBusy: false,
    lastRunKind: new Map(),
    statusFilter: "all",
    query: "",
    editorMode: "preview",
    threadOpen: readThreadOpen(),
    launchLane: "middle",
    promptDrafts: new Map(),
    editDrafts: new Map(),
    subTitleDrafts: new Map(),
    selectedProposals: new Map(),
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
    lastJson: null,
    sidebarDigest: null,
    mainDigest: null,
    liveRefs: null,
    dom: null,
  };

  const models = modelReports({
    onChange: () => {
      ui.modelsSeq += 1;
      if (isRendered()) render();
    },
    onError: () => {},
  });

  function mdOptsFor(plan) {
    const root = getCurrentRepoRoot?.();
    return { files: Boolean(root && plan?.repoPath && plan.repoPath === root) };
  }

  function currentPlan() {
    if (!ui.plans.length) return null;
    if (ui.embeddedHost !== null) {
      return ui.embeddedPlanId ? (ui.plans.find((p) => p.id === ui.embeddedPlanId) ?? null) : null;
    }
    if (ui.selectedId) {
      const found = ui.plans.find((p) => p.id === ui.selectedId);
      if (found) return found;
    }
    ui.selectedId = ui.plans[0].id;
    return ui.plans[0];
  }

  function isRendered() {
    return ui.shown || ui.embeddedHost !== null;
  }

  function syncActiveBadge() {
    const hasGates = (getPendingGates?.() ?? []).length > 0;
    onActiveChange?.(hasActivePlanRun(ui.plans) || hasGates, hasGates);
  }

  function syncPoll() {
    clearTimeout(ui.pollTimer);
    ui.pollTimer = null;
    if (!isRendered()) return;
    if (hasActivePlanRun(ui.plans)) {
      ui.pollTimer = setTimeout(() => void load({ background: true }), PLAN_POLL_MS);
    }
  }

  function setThreadOpen(open) {
    ui.threadOpen = Boolean(open);
    saveThreadOpen(ui.threadOpen);
    if (ui.dom?.threadToggleBtn) {
      ui.dom.threadToggleBtn.setAttribute("aria-pressed", String(ui.threadOpen));
      ui.dom.threadToggleBtn.setAttribute(
        "aria-label",
        ui.threadOpen ? "Hide planner thread" : "Show planner thread",
      );
    }
    viewEl?.classList.toggle("plan-thread-collapsed", !ui.threadOpen);
    ui.dom?.shell?.classList.toggle("plan-thread-collapsed", !ui.threadOpen);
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
        if (ui.embeddedHost !== null && ui.embeddedPlanId) {
          ui.selectedId = ui.embeddedPlanId;
        } else if (ui.selectedId && !ui.plans.some((p) => p.id === ui.selectedId)) {
          ui.selectedId = ui.plans[0]?.id ?? null;
        }
        syncActiveBadge();
        if (isRendered()) {
          const settingsView = getSettingsView?.();
          if (settingsView?.settings) models.request(settingsView.settings);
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

  function ensureShell() {
    if (ui.dom) return;

    // ---- Left Sidebar (#plan-sidebar) ----
    const sideTop = el("div", "plan-side-controls");

    const searchInput = el("input", "field plan-search");
    searchInput.type = "search";
    searchInput.placeholder = "Filter plans…";
    searchInput.setAttribute("aria-label", "Filter planning sessions");
    searchInput.addEventListener("input", () => {
      ui.query = searchInput.value;
      renderSidebar();
    });

    function wireRovingGroup(container, itemSelector) {
      container.addEventListener("keydown", (event) => {
        const items = [...container.querySelectorAll(itemSelector)].filter((b) => !b.hidden);
        if (items.length === 0) return;
        const idx = items.indexOf(document.activeElement);
        if (idx === -1) return;
        let next = -1;
        if (event.key === "ArrowRight" || event.key === "ArrowDown")
          next = (idx + 1) % items.length;
        else if (event.key === "ArrowLeft" || event.key === "ArrowUp")
          next = (idx - 1 + items.length) % items.length;
        else if (event.key === "Home") next = 0;
        else if (event.key === "End") next = items.length - 1;
        if (next === -1) return;
        event.preventDefault();
        items[next].click();
        items[next].focus();
      });
    }

    const statusTabs = el("div", "plan-status-tabs");
    statusTabs.setAttribute("role", "radiogroup");
    statusTabs.setAttribute("aria-label", "Filter plans by status");
    const statusButtons = new Map();
    const statusCounts = new Map();
    for (const [id, label] of PLAN_STATUS_TABS) {
      const btn = el("button", "plan-status-tab");
      btn.type = "button";
      btn.setAttribute("role", "radio");
      btn.setAttribute("aria-checked", String(ui.statusFilter === id));
      btn.tabIndex = ui.statusFilter === id ? 0 : -1;
      const countEl = el("span", "plan-status-count", "0");
      btn.append(el("span", "", label), countEl);
      btn.addEventListener("click", () => {
        ui.statusFilter = id;
        for (const [key, b] of statusButtons) {
          b.setAttribute("aria-checked", String(key === id));
          b.tabIndex = key === id ? 0 : -1;
        }
        renderSidebar();
      });
      statusButtons.set(id, btn);
      statusCounts.set(id, countEl);
      statusTabs.append(btn);
    }
    wireRovingGroup(statusTabs, '[role="radio"]');

    sideTop.append(searchInput, statusTabs);
    const sideList = el("div", "plan-side-list");

    const sideFoot = el("div", "hub-side-foot");
    const footBar = el("div", "hub-side-foot-bar");
    const newBtn = el("button", "button hub-icon-btn hub-add-repo plan-new-btn");
    newBtn.type = "button";
    newBtn.append(uiIcon("plus"), el("span", "", "New Plan"));
    newBtn.addEventListener("click", () => openCreateDialog());
    footBar.append(newBtn);
    sideFoot.append(footBar);

    if (sidebarEl) {
      sidebarEl.replaceChildren(sideTop, sideList, sideFoot);
    }

    // ---- Main Canvas (#plan-view) ----
    const shell = el("div", "hub-shell plan-shell");
    const mainPane = el("section", "pane hub-main plan-main");

    const topBar = el("header", "hub-head hub-top-bar");
    const topRow = el("div", "hub-head-row");
    const topLeft = el("div", "hub-top-left");
    const topCrumb = el("span", "hub-top-crumb");
    const topStatus = el("span", "plan-top-status");
    topLeft.append(el("h1", "hub-title", "Plan"), topCrumb, topStatus);

    const topControls = el("div", "hub-queue-controls");
    const modeTabs = el("div", "plan-mode-tabs");
    modeTabs.setAttribute("role", "tablist");
    modeTabs.setAttribute("aria-label", "Plan view mode");
    const previewTab = el("button", "plan-mode-tab", "Preview");
    previewTab.type = "button";
    previewTab.setAttribute("role", "tab");
    previewTab.tabIndex = ui.editorMode === "preview" ? 0 : -1;
    const editTab = el("button", "plan-mode-tab", "Edit");
    editTab.type = "button";
    editTab.setAttribute("role", "tab");
    editTab.tabIndex = ui.editorMode === "edit" ? 0 : -1;
    previewTab.addEventListener("click", () => {
      ui.editorMode = "preview";
      renderMain();
    });
    editTab.addEventListener("click", () => {
      ui.editorMode = "edit";
      renderMain();
    });
    modeTabs.append(previewTab, editTab);
    wireRovingGroup(modeTabs, '[role="tab"]');

    const judgeBtn = el("button", "button hub-icon-btn plan-judge-btn");
    judgeBtn.type = "button";
    judgeBtn.append(uiIcon("sparkles"), el("span", "", "Judge Plan"));
    judgeBtn.addEventListener("click", () => {
      const plan = currentPlan();
      if (plan) void triggerJudge(plan);
    });

    const threadToggleBtn = el("button", "icon-button pane-toggle-btn");
    threadToggleBtn.id = "plan-toggle-thread";
    threadToggleBtn.type = "button";
    threadToggleBtn.title = "Toggle planner thread";
    threadToggleBtn.append(uiIcon("panelRight"));
    threadToggleBtn.addEventListener("click", () => setThreadOpen(!ui.threadOpen));

    topControls.append(modeTabs, judgeBtn, threadToggleBtn);
    topRow.append(topLeft, topControls);
    topBar.append(topRow);

    const stage = el("div", "plan-stage");
    mainPane.append(topBar, stage);
    shell.append(mainPane);
    (ui.embeddedHost ?? viewEl)?.replaceChildren(shell);

    ui.dom = {
      shell,
      sideList,
      statusButtons,
      statusCounts,
      searchInput,
      topCrumb,
      topStatus,
      modeTabs,
      previewTab,
      editTab,
      judgeBtn,
      threadToggleBtn,
      stage,
    };
    setThreadOpen(ui.threadOpen);
  }

  function renderSidebar() {
    ensureShell();
    const { sideList, statusCounts } = ui.dom;
    const counts = countPlansByStatus(ui.plans);
    for (const [id, node] of statusCounts) {
      node.textContent = String(counts[id] ?? 0);
    }

    const filtered = filterPlans(ui.plans, {
      status: ui.statusFilter,
      query: ui.query,
    });
    const pendingGates = getPendingGates?.() ?? [];
    if (ui.selectedGateId && !pendingGates.some((g) => g.id === ui.selectedGateId)) {
      ui.selectedGateId = null;
    }
    const sidebarDigest = JSON.stringify({
      selectedId: ui.selectedId,
      selectedGateId: ui.selectedGateId,
      statusFilter: ui.statusFilter,
      query: ui.query,
      total: ui.plans.length,
      gates: pendingGates.map((g) => [g.id, g.number, g.title, g.lane, g.status]),
      items: filtered.map((p) => [
        p.id,
        p.repoName,
        p.title,
        p.status,
        p.sourceIssue?.number ?? null,
        p.updatedAt ?? 0,
        p.document?.steps?.length ?? 0,
        p.subIssues?.length ?? 0,
      ]),
    });
    if (sidebarDigest === ui.sidebarDigest) return;
    ui.sidebarDigest = sidebarDigest;
    const savedScroll = sideList.scrollTop;

    if (!filtered.length && pendingGates.length === 0) {
      const empty = el(
        "div",
        "hub-side-empty",
        ui.plans.length === 0
          ? "No plans yet. Click New Plan or open an issue to start planning."
          : "No plans match the current filter.",
      );
      sideList.replaceChildren(empty);
      return;
    }

    const groups = groupPlansByRepo(filtered);
    const frag = document.createDocumentFragment();
    if (pendingGates.length > 0) {
      const gateSection = el("div", "plan-repo-group");
      const gateHead = el("div", "plan-repo-head");
      gateHead.append(
        el("span", "plan-repo-name tone-attention", "Waiting for Approval"),
        el("span", "plan-repo-count", String(pendingGates.length)),
      );
      gateSection.append(gateHead);
      const gateList = el("div", "plan-repo-items");
      for (const pipe of pendingGates) {
        const selected = ui.selectedGateId === pipe.id;
        const row = el(
          "button",
          `hub-tree-item hub-card plan-list-item is-gate${selected ? " selected" : ""}`,
        );
        row.type = "button";
        row.dataset.focusKey = `gate:${pipe.id}`;
        row.addEventListener("click", () => {
          ui.selectedGateId = pipe.id;
          render();
        });
        const top = el("div", "plan-item-top");
        top.append(
          el("span", "plan-item-id", pipe.id),
          el("span", "plan-item-issue", `#${pipe.number}`),
          el("span", "plan-status-pill tone-attention", "Plan Gate"),
        );
        row.append(
          top,
          el("div", "hub-card-title", pipe.title),
          el("div", "plan-item-meta", `${laneLabel(pipe.lane)} Lane · Awaiting your approval`),
        );
        gateList.append(row);
      }
      gateSection.append(gateList);
      frag.append(gateSection);
    }
    for (const group of groups) {
      const section = el("div", "plan-repo-group");
      const head = el("div", "plan-repo-head");
      head.append(
        el("span", "plan-repo-name", group.repoName),
        el("span", "plan-repo-count", String(group.plans.length)),
      );
      section.append(head);

      const list = el("div", "plan-repo-items");
      for (const plan of group.plans) {
        const selected = !ui.selectedGateId && plan.id === ui.selectedId;
        const row = el(
          "button",
          `hub-tree-item hub-card plan-list-item${selected ? " selected" : ""}`,
        );
        row.type = "button";
        row.dataset.planId = plan.id;
        row.dataset.focusKey = plan.id;
        row.addEventListener("click", () => {
          ui.selectedGateId = null;
          ui.selectedId = plan.id;
          ui.editorMode = "preview";
          render();
        });

        const top = el("div", "plan-item-top");
        const idChip = el("span", "plan-item-id", plan.id);
        const badge = el(
          "span",
          `plan-status-pill ${planStatusTone(plan.status)}`,
          planStatusLabel(plan.status),
        );
        top.append(idChip);
        if (plan.sourceIssue) {
          top.append(el("span", "plan-item-issue", `#${plan.sourceIssue.number}`));
        }
        top.append(badge);

        const titleEl = el("div", "hub-card-title", plan.title);
        const meta = el("div", "plan-item-meta");
        const subCount = plan.subIssues?.length ?? 0;
        const bits = [formatAge(plan.updatedAt)];
        if (plan.document?.steps?.length) bits.push(`${plan.document.steps.length} steps`);
        if (subCount > 0) bits.push(`${subCount} sub-issues`);
        meta.textContent = bits.join(" · ");

        row.append(top, titleEl, meta);
        list.append(row);
      }
      section.append(list);
      frag.append(section);
    }
    keepFocus(sideList, () => {
      sideList.replaceChildren(frag);
    });
    sideList.scrollTop = savedScroll;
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
    let draft = ui.editDrafts.get(plan.id);
    if (!draft) {
      draft = initialEditDraft(plan);
      ui.editDrafts.set(plan.id, draft);
    }
    return draft;
  }

  function isEditDraftDirty(plan, draft) {
    if (!plan || !draft) return false;
    const base = initialEditDraft(plan);
    return Object.keys(base).some((key) => draft[key] !== base[key]);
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
      if (ui.selectedId === plan.id) ui.editorMode = "preview";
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

  async function sendTurn(plan, promptText, { split = false } = {}) {
    const text = String(promptText ?? "").trim();
    if (!text || ui.startingTurn.has(plan.id) || plan.activeRunId) return;
    if (ui.editorMode === "edit" && isEditDraftDirty(plan, ui.editDrafts.get(plan.id))) {
      onError?.("Save or cancel your manual plan edits before sending a planner turn.");
      return;
    }
    ui.lastRunKind.set(plan.id, split ? "split" : "turn");
    ui.startingTurn.add(plan.id);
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
      ui.promptDrafts.set(plan.id, "");
      ui.editDrafts.delete(plan.id);
      upsertPlan(updated);
      render();
    } catch (error) {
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
    if (plan.activeRunId || ui.startingTurn.has(plan.id)) return;
    ui.lastRunKind.set(plan.id, "judge");
    ui.startingTurn.add(plan.id);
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
      if (ui.selectedId === plan.id) {
        ui.selectedId = ui.plans[0]?.id ?? null;
      }
      syncActiveBadge();
      syncPoll();
      render();
      onNotice?.(`Deleted ${plan.id}.`);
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
    if (ui.editorMode === "edit" && ui.editDirty) {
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
    if (!onLaunchLane || ui.launching.has(plan.id)) return;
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

  function renderSubIssuesSection(plan) {
    const subs = plan.subIssues ?? [];
    const section = el("section", "plan-card plan-subissues-card");
    const head = el("div", "plan-card-head");
    const titleWrap = el("div", "plan-card-title-wrap");
    titleWrap.append(
      el("h3", "hub-subhead", "Sub-Issues Breakdown"),
      el("span", "hub-roster-count", String(subs.length)),
    );
    const headActions = el("div", "plan-card-actions");

    const addBtn = el("button", "button", "+ Add Sub-Issue");
    addBtn.type = "button";
    addBtn.disabled = Boolean(plan.activeRunId);
    addBtn.addEventListener("click", () => {
      void queuePlanPatch(plan.id, (latest) => {
        const latestSubs = latest.subIssues ?? [];
        const maxNum = latestSubs.reduce((max, s) => {
          const m = /^S(\d+)$/.exec(s.id ?? "");
          return m ? Math.max(max, Number(m[1])) : max;
        }, 0);
        const nextNum = maxNum + 1;
        return {
          subIssues: [
            ...latestSubs,
            {
              id: `S${nextNum}`,
              title: `Sub-task ${nextNum}`,
              summary: "",
              steps: [],
              labels: [...(latest.labels ?? [])],
              dependsOn: [],
              included: true,
            },
          ],
        };
      });
    });

    const regenBtn = el("button", "button", "Ask Planner to Split");
    regenBtn.type = "button";
    regenBtn.disabled = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    regenBtn.addEventListener("click", () => {
      void sendTurn(plan, PLAN_QUICK_ACTIONS[2].prompt, { split: true });
    });
    headActions.append(addBtn, regenBtn);
    head.append(titleWrap, headActions);
    section.append(head);

    if (!subs.length) {
      section.append(
        el(
          "p",
          "hub-insp-hint",
          "Default handoff creates 1 focused issue. Split into sub-issues whenever a feature spans multiple PRs.",
        ),
      );
      return section;
    }

    const list = el("div", "plan-subissue-list");
    for (const sub of subs) {
      const row = el("div", `plan-subissue-row${sub.included === false ? " is-excluded" : ""}`);
      const cb = postilCheckbox({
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
      const body = el("div", "plan-subissue-body");
      const titleLine = el("div", "plan-subissue-title-line");
      titleLine.append(el("span", "plan-subissue-id", sub.id));
      const draftKey = `${plan.id}:${sub.id}`;
      const titleInput = el("input", "field plan-subissue-title-input");
      titleInput.type = "text";
      titleInput.value = ui.subTitleDrafts.get(draftKey) ?? sub.title;
      titleInput.disabled = Boolean(sub.issueNumber);
      titleInput.dataset.focusKey = `plan-sub-title:${plan.id}:${sub.id}`;
      titleInput.addEventListener("input", () => {
        ui.subTitleDrafts.set(draftKey, titleInput.value);
      });
      titleInput.addEventListener("change", () => {
        const trimmed = titleInput.value.trim();
        ui.subTitleDrafts.delete(draftKey);
        if (!trimmed || trimmed === sub.title) return;
        void queuePlanPatch(plan.id, (latest) => ({
          subIssues: (latest.subIssues ?? []).map((s) =>
            s.id === sub.id ? { ...s, title: trimmed } : s,
          ),
        }));
      });
      titleLine.append(titleInput);

      if (sub.issueNumber && webUrl(sub.issueUrl)) {
        const link = el("a", "plan-issue-link", `#${sub.issueNumber} ↗`);
        link.href = webUrl(sub.issueUrl);
        link.rel = "noopener noreferrer";
        titleLine.append(link);
      } else {
        const delBtn = el("button", "icon-button plan-subissue-del");
        delBtn.type = "button";
        delBtn.title = "Remove sub-issue";
        delBtn.setAttribute("aria-label", `Remove ${sub.title}`);
        delBtn.textContent = "×";
        delBtn.addEventListener("click", () => {
          ui.subTitleDrafts.delete(draftKey);
          void queuePlanPatch(plan.id, (latest) => ({
            subIssues: (latest.subIssues ?? []).filter((s) => s.id !== sub.id),
          }));
        });
        titleLine.append(delBtn);
      }

      body.append(titleLine);
      if (sub.summary) {
        body.append(el("p", "plan-subissue-summary", sub.summary));
      }
      if (sub.dependsOn?.length) {
        body.append(el("div", "plan-subissue-deps", `Depends on: ${sub.dependsOn.join(", ")}`));
      }
      row.append(cb, body);
      list.append(row);
    }
    section.append(list);
    return section;
  }

  function renderJudgeSection(plan) {
    const judge = plan.judge;
    if (!judge) return null;
    const section = el("section", "plan-card plan-judge-card");
    const head = el("div", "plan-card-head");
    const titleWrap = el("div", "plan-card-title-wrap");
    const verdictTone = judge.verdict === "approve" ? "tone-added" : "tone-attention";
    titleWrap.append(
      el("h3", "hub-subhead", "Plan Judge Critique"),
      el("span", `plan-status-pill ${verdictTone}`, judge.verdict.toUpperCase()),
    );
    head.append(titleWrap);

    const selected = proposalSetFor(plan);
    let applyBtn = null;
    const syncApplyDisabled = () => {
      if (!applyBtn) return;
      applyBtn.disabled =
        Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id) || selected.size === 0;
    };
    if (judge.proposals?.length) {
      applyBtn = el("button", "button primary", "Apply Selected to Plan");
      applyBtn.type = "button";
      syncApplyDisabled();
      applyBtn.addEventListener("click", () => {
        const chosen = judge.proposals.filter((p) => selected.has(p.id));
        if (!chosen.length) return;
        const lines = chosen.map((p) => `- ${p.id} (${p.priority}): ${p.title} — ${p.detail}`);
        const prompt = `Incorporate these selected Plan Judge proposals into the Plan Document:\n\n${lines.join("\n")}`;
        void sendTurn(plan, prompt);
      });
      head.append(applyBtn);
    }
    section.append(head);

    const mdOpts = mdOptsFor(plan);
    if (judge.critique) {
      section.append(markdownView(judge.critique, "hub-prose md-small", mdOpts));
    }

    if (judge.proposals?.length) {
      const list = el("div", "proposal-list");
      for (const prop of judge.proposals) {
        const row = el("label", "proposal-item");
        const cb = postilCheckbox({
          checked: selected.has(prop.id),
          disabled: Boolean(plan.activeRunId),
          ariaLabel: `Select proposal ${prop.id}: ${prop.title}`,
          onChange: (checked) => {
            if (checked) selected.add(prop.id);
            else selected.delete(prop.id);
            syncApplyDisabled();
            const seq = (ui.proposalSeq?.get(plan.id) ?? 0) + 1;
            if (!ui.proposalSeq) ui.proposalSeq = new Map();
            ui.proposalSeq.set(plan.id, seq);
            void queuePlanPatch(plan.id, (latest) => {
              const next = new Set(latest.acceptedProposals ?? []);
              if (checked) next.add(prop.id);
              else next.delete(prop.id);
              return { acceptedProposals: [...next] };
            }).then((updated) => {
              // Only sync optimistic state from the latest queued patch response.
              if (ui.proposalSeq.get(plan.id) !== seq) return;
              if (!updated) {
                ui.selectedProposals.delete(plan.id);
                ui.mainDigest = null;
                render();
              } else {
                ui.selectedProposals.set(plan.id, new Set(updated.acceptedProposals ?? []));
              }
            });
          },
        });
        const text = el("div", "proposal-text");
        text.append(
          el("div", "proposal-title", `${prop.id} · ${prop.title} (${prop.priority})`),
          markdownView(prop.detail, "md-small md-soft", mdOpts),
        );
        row.append(cb, text);
        list.append(row);
      }
      section.append(list);
    }
    return section;
  }

  function renderPublishedSection(plan) {
    const issues = plan.publishedIssues ?? [];
    if (!issues.length) return null;
    const section = el("section", "plan-card plan-published-card");
    const head = el("div", "plan-card-head");
    head.append(el("h3", "hub-subhead", "Published GitHub Issues"));
    section.append(head);

    const list = el("div", "plan-published-list");
    for (const issue of issues) {
      const row = el("div", "plan-published-row");
      const meta = el("div", "plan-published-meta");
      meta.append(
        el("span", "plan-published-num", `#${issue.number}`),
        el("span", "plan-published-title", issue.title),
      );
      if (issue.role) {
        meta.append(el("span", "plan-status-pill tone-muted", issue.role));
      }
      const actions = el("div", "plan-published-actions");
      if (onOpenHubIssue) {
        const hubBtn = el("button", "button", "Open in Hub");
        hubBtn.type = "button";
        hubBtn.addEventListener("click", () => onOpenHubIssue(plan.repoPath, issue.number));
        actions.append(hubBtn);
      }
      if (webUrl(issue.url)) {
        const link = el("a", "button", "GitHub ↗");
        link.href = webUrl(issue.url);
        link.rel = "noopener noreferrer";
        actions.append(link);
      }
      row.append(meta, actions);
      list.append(row);
    }
    section.append(list);
    return section;
  }

  function renderDocumentPane(plan) {
    const col = el("div", "plan-doc-col");
    const inner = el("div", "plan-doc-inner");

    // Header row: editable title + metadata + delete
    const docHead = el("div", "plan-doc-head");
    const titleWrap = el("div", "plan-doc-title-wrap");
    const titleEl = el("h2", "hub-insp-title plan-doc-title", plan.title);
    titleWrap.append(titleEl);
    const metaRow = el("div", "plan-doc-meta-row");
    metaRow.append(el("span", "hub-repo-pill", plan.repoName));
    if (plan.sourceIssue) {
      if (webUrl(plan.sourceIssue.url)) {
        const srcLink = el("a", "plan-issue-link", `Source Issue #${plan.sourceIssue.number} ↗`);
        srcLink.href = webUrl(plan.sourceIssue.url);
        srcLink.rel = "noopener noreferrer";
        metaRow.append(srcLink);
      } else {
        metaRow.append(el("span", "plan-item-issue", `Source #${plan.sourceIssue.number}`));
      }
    }
    for (const label of plan.labels ?? []) {
      metaRow.append(el("span", "hub-label-chip", label));
    }
    titleWrap.append(metaRow);

    const headRight = el("div", "plan-doc-head-actions");
    const delBtn = el("button", "button plan-delete-btn", "Delete");
    delBtn.type = "button";
    delBtn.disabled = Boolean(plan.activeRunId);
    actOnSecondClick(delBtn, {
      arm: () => {
        delBtn.textContent = "Confirm Delete";
      },
      disarm: () => {
        delBtn.textContent = "Delete";
      },
      act: () => void deletePlan(plan),
    });
    headRight.append(delBtn);
    docHead.append(titleWrap, headRight);
    inner.append(docHead);

    if (plan.lastError) {
      const errBanner = el("div", "hub-banner tone-error plan-error-banner");
      errBanner.append(el("span", "", plan.lastError));
      const lastKind = ui.lastRunKind.get(plan.id) ?? "turn";
      const lastUserTurn = [...(plan.turns ?? [])].reverse().find((t) => t.role === "user");
      if (!plan.activeRunId && (lastKind === "judge" || lastUserTurn?.prompt)) {
        const retryBtn = el("button", "button", "Retry");
        retryBtn.type = "button";
        retryBtn.disabled = ui.startingTurn.has(plan.id);
        retryBtn.addEventListener("click", () => {
          if (lastKind === "judge") void triggerJudge(plan);
          else void sendTurn(plan, lastUserTurn.prompt, { split: lastKind === "split" });
        });
        errBanner.append(retryBtn);
      }
      inner.append(errBanner);
    }

    if (ui.editorMode === "edit") {
      const draft = editDraftFor(plan);
      const form = el("section", "plan-card plan-edit-card");
      const addField = (labelText, key, multiline = false, rows = 3, placeholder = "") => {
        const wrap = el("label", "plan-edit-field");
        wrap.append(el("span", "hub-subhead", labelText));
        const input = el(multiline ? "textarea" : "input", "field");
        if (!multiline) input.type = "text";
        else input.rows = rows;
        input.value = draft[key];
        input.placeholder = placeholder;
        input.dataset.focusKey = `plan-edit:${plan.id}:${key}`;
        input.addEventListener("input", () => {
          draft[key] = input.value;
        });
        wrap.append(input);
        return wrap;
      };

      form.append(
        addField("Title", "title", false, 1, "Short, clear issue/plan title"),
        addField("Labels (comma-separated)", "labels", false, 1, "enhancement, ui"),
        addField("Goal / Context", "goal", true, 2, "Problem statement or goal"),
        addField("Summary", "summary", true, 2, "Executive summary of the plan"),
        addField("Approach", "approach", true, 4, "Architectural approach & key design decisions"),
        addField(
          "Implementation Steps (one per line, optional `path — change`)",
          "steps",
          true,
          5,
          "src/plans.rs — Add PlanManager persistence",
        ),
        addField("Invariants (one per line)", "invariants", true, 3, "Must remain read-only"),
        addField("Risks & Mitigations (one per line)", "risks", true, 3, "Edge cases to guard"),
        addField("Verification & Tests (one per line)", "tests", true, 3, "cargo test --locked"),
      );

      const foot = el("div", "plan-edit-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", () => {
        ui.editDrafts.delete(plan.id);
        ui.editorMode = "preview";
        renderMain();
      });
      const isSaving = ui.savingEdit.has(plan.id);
      const saveBtn = el("button", "button primary", isSaving ? "Saving…" : "Save Changes");
      saveBtn.type = "button";
      saveBtn.disabled = isSaving;
      saveBtn.addEventListener("click", () => void saveEditDraft(plan));
      foot.append(cancelBtn, saveBtn);
      form.append(foot);
      inner.append(form);
    } else {
      const docCard = el("section", "plan-card plan-preview-card");
      if (plan.document) {
        docCard.append(markdownView(planDocumentToMarkdown(plan), "hub-prose", mdOptsFor(plan)));
      } else {
        const empty = el("div", "plan-doc-empty");
        empty.append(
          el("h3", "plan-doc-empty-title", "Ready to plan"),
          el(
            "p",
            "hub-insp-hint",
            plan.goal
              ? `Goal: ${plan.goal}`
              : "Use the Planner Thread on the right to explore the repository read-only and draft a structured plan, or switch to Edit to write one directly.",
          ),
        );
        const startRow = el("div", "plan-doc-empty-actions");
        const draftBtn = el("button", "button primary", "Draft Architecture Plan");
        draftBtn.type = "button";
        draftBtn.disabled = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
        draftBtn.addEventListener("click", () => {
          void sendTurn(plan, PLAN_QUICK_ACTIONS[0].prompt);
        });
        const clarifyBtn = el("button", "button", "Ask Clarifying Questions");
        clarifyBtn.type = "button";
        clarifyBtn.disabled = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
        clarifyBtn.addEventListener("click", () => {
          void sendTurn(plan, PLAN_QUICK_ACTIONS[1].prompt);
        });
        const manualBtn = el("button", "button", "Write Manually");
        manualBtn.type = "button";
        manualBtn.addEventListener("click", () => {
          ui.editorMode = "edit";
          renderMain();
        });
        startRow.append(draftBtn, clarifyBtn, manualBtn);
        empty.append(startRow);
        docCard.append(empty);
      }
      inner.append(docCard);
    }

    const judgeEl = renderJudgeSection(plan);
    if (judgeEl) inner.append(judgeEl);

    inner.append(renderSubIssuesSection(plan));

    const publishedEl = renderPublishedSection(plan);
    if (publishedEl) inner.append(publishedEl);

    col.append(inner);
    return col;
  }

  function renderThreadRail(plan) {
    const rail = el("aside", "plan-thread-rail");
    rail.setAttribute("aria-label", "Planner Thread & Handoff");

    // Header + paired Agent & Model pickers (fixed identical peer styling)
    const head = el("div", "plan-thread-head");
    head.append(el("div", "hub-subhead", "Planner Thread"));
    const settingsView = getSettingsView?.();
    const enabledAgents = settingsView?.settings?.enabledAgents ?? [];
    const defaultAgent =
      settingsView?.settings?.modelTiers?.frontier?.[0]?.name ??
      settingsView?.settings?.agent?.name ??
      enabledAgents[0] ??
      "";
    const chosenAgent = plan.agent || defaultAgent;
    if (enabledAgents.length || chosenAgent) {
      const choices = enabledAgents.includes(chosenAgent)
        ? enabledAgents
        : [chosenAgent, ...enabledAgents].filter(Boolean);
      const controlsRow = el("div", "hub-wb-stage-controls plan-agent-controls");
      const agentSelect = selectBox(
        `plan-agent-${plan.id}`,
        "Planner agent",
        choices.map((name) => [name, name]),
        chosenAgent,
        (nextAgent) => {
          void updatePlanPatch(plan.id, { agent: nextAgent, model: null });
        },
      );
      const agentCell = el("span", "slot-agent");
      const logo = agentLogoIcon(chosenAgent);
      if (logo) agentCell.append(logo);
      agentCell.append(picker(agentSelect));

      const modelCell = modelSelect(
        `plan-model-${plan.id}`,
        { name: chosenAgent, model: plan.model ?? null },
        models.models[chosenAgent],
        (nextModel) => {
          void updatePlanPatch(plan.id, { agent: chosenAgent, model: nextModel ?? null });
        },
      );
      controlsRow.append(agentCell, modelCell);
      head.append(controlsRow);
    }
    rail.append(head);

    // Scrollable conversation body
    const turnsBody = el("div", "plan-thread-body");
    if (!plan.turns?.length && !plan.activeRunId) {
      turnsBody.append(
        el(
          "div",
          "plan-thread-empty",
          "Ask the Planner to inspect files, compare approaches, clarify edge cases, or split large features into sub-issues.",
        ),
      );
    } else {
      for (const turn of plan.turns ?? []) {
        const bubble = el("article", `plan-turn role-${turn.role}`);
        const turnHead = el("div", "plan-turn-head");
        const roleName =
          turn.role === "user"
            ? "You"
            : turn.role === "judge"
              ? `Plan Judge${turn.agent ? ` · ${turn.agent}` : ""}`
              : `Planner${turn.agent ? ` · ${turn.agent}` : ""}`;
        turnHead.append(
          el("span", "plan-turn-role", roleName),
          el("span", "plan-turn-age", formatAge(turn.createdAt)),
        );
        bubble.append(turnHead);
        if (turn.role === "user") {
          bubble.append(markdownView(turn.prompt, "md-small", mdOptsFor(plan)));
        } else {
          if (turn.reply) {
            bubble.append(markdownView(turn.reply, "hub-prose md-small", mdOptsFor(plan)));
          }
          if (turn.error) bubble.append(el("div", "plan-turn-error", turn.error));
        }
        turnsBody.append(bubble);
      }
    }

    ui.liveRefs = null;
    if (plan.activeRunId) {
      const liveCard = el("article", "plan-turn role-planner is-live");
      const liveHead = el("div", "plan-turn-head");
      const roleLabel = plan.activeRole === "judge" ? "Plan Judge" : "Planner";
      const statusWrap = el("span", "plan-live-status");
      const activityEl = el(
        "span",
        "",
        `${roleLabel} · ${plan.live?.activity || "Working read-only…"}`,
      );
      statusWrap.append(el("span", "hub-run-spinner"), activityEl);
      const stopBtn = el("button", "button plan-stop-btn", "Stop");
      stopBtn.type = "button";
      stopBtn.addEventListener("click", () => void stopRun(plan));
      liveHead.append(statusWrap, stopBtn);
      liveCard.append(liveHead);
      const replyEl = el("div", "run-message hub-prose md-small");
      if (plan.live?.reply) {
        fillMarkdown(replyEl, plan.live.reply, mdOptsFor(plan));
      } else {
        replyEl.hidden = true;
      }
      liveCard.append(replyEl);
      turnsBody.append(liveCard);
      ui.liveRefs = { planId: plan.id, roleLabel, activityEl, replyEl };
    }
    rail.append(turnsBody);

    // Quick-action prompt chips + composer
    const starting = ui.startingTurn.has(plan.id);
    const composerWrap = el("div", "plan-composer");
    const chips = el("div", "plan-quick-chips");
    for (const action of PLAN_QUICK_ACTIONS) {
      const chip = el("button", "plan-quick-chip", action.label);
      chip.type = "button";
      chip.disabled = Boolean(plan.activeRunId) || starting;
      chip.addEventListener("click", () => {
        void sendTurn(plan, action.prompt, { split: action.split });
      });
      chips.append(chip);
    }

    const inputRow = el("div", "plan-composer-row");
    const input = el("textarea", "field plan-composer-input");
    input.rows = 3;
    input.placeholder = "Guide the planner, answer questions, or refine the spec… (⌘↵)";
    input.value = ui.promptDrafts.get(plan.id) ?? "";
    input.disabled = Boolean(plan.activeRunId) || starting;
    input.dataset.focusKey = `plan-prompt:${plan.id}`;
    input.addEventListener("input", () => {
      ui.promptDrafts.set(plan.id, input.value);
    });
    input.addEventListener("keydown", (event) => {
      if (isComposing(event)) return;
      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        void sendTurn(plan, input.value);
      }
    });
    const dictation = attachDictation(input, { onError });
    const sendBtn = el("button", "button plan-send-btn", starting ? "…" : "Send");
    sendBtn.type = "button";
    sendBtn.disabled = Boolean(plan.activeRunId) || starting;
    sendBtn.addEventListener("click", () => void sendTurn(plan, input.value));

    const composerTools = el("div", "plan-composer-tools");
    composerTools.append(dictation.button, sendBtn);
    inputRow.append(input, composerTools);
    composerWrap.append(chips, inputRow);
    rail.append(composerWrap);

    return rail;
  }

  function renderHandoffBar(plan) {
    // Persistent Handoff Bar docked below the split workspace so collapsing the Planner Thread
    // (`⌥⌘B`) never hides Publish or Launch controls.
    const foot = el("footer", "plan-handoff-foot plan-handoff-dock");
    const laneRow = el("div", "plan-lane-row");
    laneRow.append(el("span", "plan-lane-caption", "Execution"));
    const laneTabs = el("div", "plan-lane-tabs");
    laneTabs.setAttribute("role", "radiogroup");
    laneTabs.setAttribute("aria-label", "Implementation lane");
    const laneNames = {
      easy: "Implement",
      middle: "+ Review",
      hard: "+ Dual Review",
    };
    for (const lane of LAUNCH_LANES) {
      const btn = el("button", "plan-lane-tab", laneNames[lane] ?? laneLabel(lane));
      btn.type = "button";
      btn.setAttribute("role", "radio");
      btn.setAttribute("aria-checked", String(ui.launchLane === lane));
      btn.title = `${laneLabel(lane)} Lane (uses this approved plan and skips re-planning)`;
      btn.addEventListener("click", () => {
        ui.launchLane = lane;
        renderMain();
      });
      laneTabs.append(btn);
    }
    laneRow.append(laneTabs);

    const actions = el("div", "plan-handoff-actions");
    const selectedSubs = selectedUnpublishedSubIssues(plan);
    const hasIncluded = (plan.subIssues ?? []).some((s) => s.included !== false);
    const hasParent = (plan.publishedIssues ?? []).some((i) => i.role === "parent");
    const hasSingleIssue = (plan.publishedIssues ?? []).some((i) => i.role === "issue");
    const alreadyPublished = (hasParent && selectedSubs.length === 0) || hasSingleIssue;
    const needsParent = hasIncluded && !hasParent;
    const hasSplit = selectedSubs.length > 0 || needsParent;
    const splitCount = selectedSubs.length + (needsParent ? 1 : 0);
    const ready = isPlanReadyToPublish(plan);
    const isExporting = ui.exporting.has(plan.id);
    const isPublishing = ui.publishing.has(plan.id);
    const isLaunching = ui.launching.has(plan.id);
    const busy = isExporting || isPublishing || isLaunching || Boolean(plan.activeRunId);
    const existingTarget = primaryPublishedIssue(plan);
    const notReadyHint =
      "Complete the plan (summary and approach or steps) before publishing or launching";

    const publishLabel =
      plan.sourceIssue && !hasSplit
        ? `Post Plan to #${plan.sourceIssue.number}`
        : hasSplit
          ? selectedSubs.length === 0 && needsParent
            ? "Publish Tracking Issue"
            : `Publish ${splitCount} Issue${splitCount === 1 ? "" : "s"}`
          : alreadyPublished
            ? "Published"
            : "Publish Issue";
    const publishBtn = el(
      "button",
      "button plan-handoff-btn",
      isPublishing ? "Publishing…" : publishLabel,
    );
    publishBtn.type = "button";
    publishBtn.disabled =
      busy || !ready || !ui.ghAvailable || (alreadyPublished && !plan.sourceIssue && !hasSplit);
    publishBtn.title = !ready
      ? notReadyHint
      : !ui.ghAvailable
        ? "Install and authenticate GitHub CLI (gh) to publish issues"
        : alreadyPublished && !plan.sourceIssue && !hasSplit
          ? "This plan has already been published to GitHub"
          : publishLabel;
    publishBtn.addEventListener("click", () => {
      void publishPlan(plan, { publishSubIssues: hasSplit, launch: false });
    });

    const primaryLabel = existingTarget
      ? `Launch ${laneNames[ui.launchLane] ?? laneLabel(ui.launchLane)} →`
      : "Publish & Launch →";
    const launchBtn = el(
      "button",
      "button primary plan-handoff-btn",
      isLaunching ? "Launching…" : primaryLabel,
    );
    launchBtn.type = "button";
    launchBtn.disabled = busy || !ready || (!existingTarget && !ui.ghAvailable);
    launchBtn.title = !ready
      ? notReadyHint
      : !existingTarget && !ui.ghAvailable
        ? "Install and authenticate GitHub CLI (gh) to publish and launch"
        : primaryLabel;
    launchBtn.addEventListener("click", () => {
      if (existingTarget) {
        void launchIssueLane(plan, existingTarget);
      } else {
        void publishPlan(plan, { publishSubIssues: hasSplit, launch: true });
      }
    });

    const saveDocBtn = el(
      "button",
      "button plan-handoff-btn",
      isExporting ? "Saving…" : "Save to docs/plans/",
    );
    saveDocBtn.type = "button";
    saveDocBtn.disabled = busy || !ready;
    saveDocBtn.title = !ready
      ? notReadyHint
      : "Save this plan as Markdown in docs/plans/ inside the repository";
    saveDocBtn.addEventListener("click", () => {
      void exportPlanToDocs(plan);
    });

    actions.append(saveDocBtn, publishBtn, launchBtn);
    foot.append(laneRow, actions);
    return foot;
  }

  function renderPlanGateWorkspace(pipe) {
    const { topCrumb, topStatus, modeTabs, judgeBtn, threadToggleBtn, stage } = ui.dom;
    topCrumb.hidden = false;
    topCrumb.replaceChildren(
      el("span", "hub-crumb-sep", "/"),
      el("span", "hub-crumb-repo", `${laneLabel(pipe.lane)} Lane`),
      el("span", "hub-crumb-num", `#${pipe.number}`),
    );
    topStatus.hidden = false;
    topStatus.className = "plan-status-pill tone-attention";
    topStatus.textContent = "Plan Gate";
    modeTabs.hidden = true;
    judgeBtn.hidden = true;
    threadToggleBtn.hidden = true;

    const currentPropIds = (pipe.planJudge?.proposals ?? []).map((p) => p.id);
    const propKey = currentPropIds.join("\0");
    let draft = ui.gateDrafts.get(pipe.id);
    if (!draft) {
      draft = {
        propKey,
        accepted: new Set(currentPropIds),
        extra: "",
        feedback: "",
      };
      ui.gateDrafts.set(pipe.id, draft);
    } else if (draft.propKey !== propKey) {
      draft.propKey = propKey;
      draft.accepted = new Set(currentPropIds);
    }

    const wrap = el("div", "plan-gate-unified");
    const head = el("div", "plan-doc-head");
    const titleWrap = el("div", "plan-doc-title-wrap");
    titleWrap.append(
      el("h2", "plan-doc-title", `Issue #${pipe.number}: ${pipe.title}`),
      el(
        "div",
        "plan-doc-meta",
        `${laneLabel(pipe.lane)} Lane Plan Gate · Review the Architect Plan & Judge Critique before implementation starts.`,
      ),
    );
    const headActs = el("div", "plan-doc-head-actions");
    if (onOpenGateInWork) {
      const openWorkBtn = el("button", "button", "Open in Work");
      openWorkBtn.type = "button";
      openWorkBtn.addEventListener("click", () => onOpenGateInWork(pipe.id));
      headActs.append(openWorkBtn);
    }
    head.append(titleWrap, headActs);

    const docSec = el("section", "plan-card");
    const docMd = pipe.plan
      ? planDocumentToMarkdown({ document: pipe.plan })
      : pipe.planReply || "No structured plan captured.";
    docSec.append(markdownView(docMd, "hub-prose"));

    const judgeSec = el("section", "plan-card");
    judgeSec.append(
      el(
        "div",
        "hub-subhead",
        `Plan Judge${pipe.planJudge?.verdict ? ` · ${pipe.planJudge.verdict}` : ""}`,
      ),
    );
    if (pipe.planJudge?.critique) {
      judgeSec.append(markdownView(pipe.planJudge.critique, "hub-prose"));
    }
    if (pipe.planJudge?.proposals?.length) {
      const list = el("div", "proposal-list");
      for (const prop of pipe.planJudge.proposals) {
        const row = el("label", "proposal-item");
        const cb = postilCheckbox({
          checked: draft.accepted.has(prop.id),
          disabled: ui.gateBusy,
          ariaLabel: `Accept proposal ${prop.id}`,
          onChange: (checked) => {
            if (checked) draft.accepted.add(prop.id);
            else draft.accepted.delete(prop.id);
          },
        });
        const copy = el("div", "proposal-text");
        copy.append(
          el("div", "proposal-title", `${prop.id} · ${prop.title} (${prop.priority ?? "medium"})`),
          markdownView(prop.detail || "", "hub-prose"),
        );
        row.append(cb, copy);
        list.append(row);
      }
      judgeSec.append(list);
    }

    const controls = el("section", "plan-card plan-gate-unified-controls");
    const extraArea = el("textarea", "field");
    extraArea.rows = 2;
    extraArea.dataset.focusKey = `gate-extra:${pipe.id}`;
    extraArea.placeholder = "Extra instructions for the Implementer (optional)…";
    extraArea.value = draft.extra;
    extraArea.disabled = ui.gateBusy;
    extraArea.addEventListener("input", () => {
      draft.extra = extraArea.value;
    });
    const feedbackArea = el("textarea", "field");
    feedbackArea.rows = 2;
    feedbackArea.dataset.focusKey = `gate-feedback:${pipe.id}`;
    feedbackArea.placeholder = "Or write revision feedback for the Planner…";
    feedbackArea.value = draft.feedback;
    feedbackArea.disabled = ui.gateBusy;

    const btnRow = el("div", "plan-gate-actions");
    const discardBtn = el("button", "button", "Discard Gate");
    discardBtn.type = "button";
    discardBtn.disabled = ui.gateBusy;
    actOnSecondClick(discardBtn, {
      arm: () => {
        discardBtn.textContent = "Confirm Discard";
      },
      disarm: () => {
        discardBtn.textContent = "Discard Gate";
      },
      act: async () => {
        ui.gateBusy = true;
        renderMain();
        try {
          await onGateDecision?.("discard", pipe.id, {});
          ui.gateDrafts.delete(pipe.id);
        } catch (error) {
          onError?.(String(error?.message ?? error));
        } finally {
          ui.gateBusy = false;
          render();
        }
      },
    });
    const reviseBtn = el("button", "button", "Ask Planner to Revise");
    reviseBtn.type = "button";
    reviseBtn.disabled = ui.gateBusy || !draft.feedback.trim();
    feedbackArea.addEventListener("input", () => {
      draft.feedback = feedbackArea.value;
      reviseBtn.disabled = ui.gateBusy || !draft.feedback.trim();
    });
    reviseBtn.addEventListener("click", async () => {
      if (!draft.feedback.trim()) return;
      ui.gateBusy = true;
      renderMain();
      try {
        await onGateDecision?.("revise", pipe.id, { feedback: draft.feedback.trim() });
        ui.gateDrafts.delete(pipe.id);
      } catch (error) {
        onError?.(String(error?.message ?? error));
      } finally {
        ui.gateBusy = false;
        render();
      }
    });
    const approveBtn = el("button", "button primary", "Approve Plan & Start Implementation");
    approveBtn.type = "button";
    approveBtn.disabled = ui.gateBusy;
    approveBtn.addEventListener("click", async () => {
      ui.gateBusy = true;
      renderMain();
      try {
        const validProps = new Set(currentPropIds);
        await onGateDecision?.("approve", pipe.id, {
          acceptedProposals: [...draft.accepted].filter((id) => validProps.has(id)),
          extraInstructions: draft.extra.trim() || null,
        });
        ui.gateDrafts.delete(pipe.id);
      } catch (error) {
        onError?.(String(error?.message ?? error));
      } finally {
        ui.gateBusy = false;
        render();
      }
    });
    btnRow.append(discardBtn, reviseBtn, approveBtn);
    controls.append(extraArea, feedbackArea, btnRow);

    wrap.append(head, docSec, judgeSec, controls);
    const prevScroll = stage.querySelector(".plan-gate-unified")?.scrollTop ?? 0;
    keepFocus(stage, () => stage.replaceChildren(wrap));
    const nextGate = stage.querySelector(".plan-gate-unified");
    if (nextGate) nextGate.scrollTop = prevScroll;
  }

  function renderMain() {
    ensureShell();
    const { topCrumb, topStatus, modeTabs, previewTab, editTab, judgeBtn, threadToggleBtn, stage } =
      ui.dom;
    const pendingGates = getPendingGates?.() ?? [];
    if (ui.selectedGateId) {
      const gatePipe = pendingGates.find((g) => g.id === ui.selectedGateId);
      if (gatePipe) {
        const gateDigest = JSON.stringify([
          "gate",
          gatePipe.id,
          gatePipe.status,
          gatePipe.title,
          gatePipe.plan ?? null,
          gatePipe.planReply ?? null,
          gatePipe.planJudge ?? null,
          ui.gateBusy,
        ]);
        if (gateDigest === ui.mainDigest) return;
        ui.mainDigest = gateDigest;
        ui.liveRefs = null;
        renderPlanGateWorkspace(gatePipe);
        return;
      }
      ui.selectedGateId = null;
    }
    threadToggleBtn.hidden = false;
    const plan = currentPlan();

    if (!plan) {
      ui.mainDigest = null;
      ui.liveRefs = null;
      topCrumb.hidden = true;
      topStatus.hidden = true;
      modeTabs.hidden = true;
      judgeBtn.hidden = true;
      const emptyStage = el("div", "hub-empty-stage");
      const card = el("div", "hub-empty-card");
      if (ui.embeddedHost && ui.embeddedPlanId && (!ui.loaded || ui.refreshing)) {
        card.append(
          el("h2", "hub-empty-title", "Loading plan…"),
          el("p", "hub-empty-copy", `Fetching ${ui.embeddedPlanId}.`),
        );
      } else {
        card.append(
          el("h2", "hub-empty-title", "Planning Mode"),
          el(
            "p",
            "hub-empty-copy",
            "Explore any repository read-only with an AI architect, iterate on a structured plan, optionally run a 2nd-model Plan Judge critique, and publish straight into GitHub issues and PR lanes.",
          ),
        );
        const startBtn = el("button", "button primary", "Start a New Plan");
        startBtn.type = "button";
        startBtn.addEventListener("click", () => openCreateDialog());
        card.append(startBtn);
      }
      emptyStage.append(card);
      stage.replaceChildren(emptyStage);
      return;
    }

    topCrumb.hidden = false;
    topCrumb.replaceChildren(
      ...(ui.embeddedHost ? [] : [el("span", "hub-crumb-sep", "/")]),
      el("span", "hub-crumb-repo", plan.repoName),
      el("span", "hub-crumb-num", plan.id),
    );
    topStatus.hidden = false;
    topStatus.className = `plan-status-pill ${planStatusTone(plan.status)}`;
    topStatus.textContent = planStatusLabel(plan.status);

    modeTabs.hidden = false;
    previewTab.setAttribute("aria-selected", String(ui.editorMode === "preview"));
    previewTab.tabIndex = ui.editorMode === "preview" ? 0 : -1;
    editTab.setAttribute("aria-selected", String(ui.editorMode === "edit"));
    editTab.tabIndex = ui.editorMode === "edit" ? 0 : -1;

    judgeBtn.hidden = false;
    judgeBtn.disabled = !isPlanReadyToPublish(plan) || ui.startingTurn.has(plan.id);

    // Structural digest excludes streaming `plan.live.reply`/`activity` so 1.2s polls update
    // live prose in-place without tearing down dictation, scroll positions, or open menus.
    const { live: _live, ...structuralPlan } = plan;
    const settingsView = getSettingsView?.();
    const enabledAgents = settingsView?.settings?.enabledAgents ?? [];
    const defaultAgent =
      settingsView?.settings?.modelTiers?.frontier?.[0]?.name ??
      settingsView?.settings?.agent?.name ??
      enabledAgents[0] ??
      "";
    const mainDigest = JSON.stringify([
      structuralPlan,
      ui.editorMode,
      ui.launchLane,
      ui.ghAvailable,
      ui.savingEdit.has(plan.id),
      ui.exporting.has(plan.id),
      ui.publishing.has(plan.id),
      ui.launching.has(plan.id),
      ui.startingTurn.has(plan.id),
      [...(ui.selectedProposals.get(plan.id) ?? [])],
      ui.modelsSeq,
      enabledAgents,
      defaultAgent,
      mdOptsFor(plan).files,
    ]);
    if (mainDigest === ui.mainDigest && ui.liveRefs?.planId === plan.id) {
      ui.liveRefs.activityEl.textContent = `${ui.liveRefs.roleLabel} · ${plan.live?.activity || "Working read-only…"}`;
      const nextReply = plan.live?.reply ?? "";
      if (nextReply) {
        ui.liveRefs.replyEl.hidden = false;
        fillMarkdown(ui.liveRefs.replyEl, nextReply, mdOptsFor(plan));
      } else {
        ui.liveRefs.replyEl.hidden = true;
      }
      return;
    }
    if (mainDigest === ui.mainDigest && !plan.activeRunId) {
      return;
    }
    ui.mainDigest = mainDigest;

    const samePlan = ui.lastMainPlanId === plan.id;
    ui.lastMainPlanId = plan.id;
    const prevDocScroll = samePlan ? (stage.querySelector(".plan-doc-col")?.scrollTop ?? 0) : 0;
    const prevThreadScroll = samePlan
      ? (stage.querySelector(".plan-thread-body")?.scrollTop ?? 0)
      : 0;
    keepFocus(stage, () => {
      const grid = el("div", "plan-workspace-grid");
      grid.append(renderDocumentPane(plan), renderThreadRail(plan));
      stage.replaceChildren(grid, renderHandoffBar(plan));
    });
    const nextDocCol = stage.querySelector(".plan-doc-col");
    const nextThreadBody = stage.querySelector(".plan-thread-body");
    if (nextDocCol) nextDocCol.scrollTop = prevDocScroll;
    if (nextThreadBody) nextThreadBody.scrollTop = prevThreadScroll;
  }

  function render() {
    if (!isRendered()) return;
    currentPlan();
    if (!ui.embeddedHost) renderSidebar();
    renderMain();
  }

  async function openCreateDialog({ repoPath = null, title = "", goal = "", labels = [] } = {}) {
    if (!createDialogEl || createDialogEl.open || ui.openingCreate) return;
    ui.openingCreate = true;
    try {
      await ensureMonitoredRepos?.();
      if (createDialogEl.open) return;
      const repos = (getMonitoredRepos?.() ?? []).filter((r) => r.exists !== false);
      if (!repos.length) {
        onError?.("Add at least one monitored repository in Hub before starting a plan.");
        return;
      }
      const currentRoot = getCurrentRepoRoot?.();
      const initialRepo =
        (repoPath && repos.find((r) => r.path === repoPath)?.path) ||
        (currentRoot && repos.find((r) => r.path === currentRoot)?.path) ||
        repos[0].path;
      openCreatePlanModal({
        dialog: createDialogEl,
        repos,
        initialRepo,
        title,
        goal,
        labels,
        fetchJson,
        onCreated(created, initialPrompt) {
          upsertPlan(created);
          ui.selectedGateId = null;
          ui.selectedId = created.id;
          ui.editorMode = "preview";
          onPlanCreated?.(created);
          render();
          if (initialPrompt) {
            void sendTurn(created, initialPrompt);
          }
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
        ui.selectedGateId = null;
        ui.selectedId = existing.id;
        ui.editorMode = "preview";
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
      ui.selectedGateId = null;
      ui.selectedId = created.id;
      ui.editorMode = "preview";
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
    ensureShell();
    const hostChanged = ui.embeddedHost !== hostEl || ui.dom.shell.parentElement !== hostEl;
    ui.embeddedHost = hostEl;
    if (hostChanged) {
      hostEl.replaceChildren(ui.dom.shell);
      setThreadOpen(ui.threadOpen);
    }
    const planChanged = hostChanged || planId !== ui.embeddedPlanId;
    ui.embeddedPlanId = planId;
    ui.selectedGateId = null;
    if (planChanged) {
      ui.selectedId = planId;
      ui.mainDigest = null;
    }
    const settingsView = getSettingsView?.();
    if (settingsView?.settings) models.request(settingsView.settings);
    render();
    if (!ui.loaded || ui.dirtyWhenHidden) {
      ui.dirtyWhenHidden = false;
      void load({ background: ui.loaded });
    } else {
      syncPoll();
    }
  }

  function unmountEmbedded() {
    if (!ui.embeddedHost) return;
    ui.embeddedHost = null;
    ui.embeddedPlanId = null;
    if (ui.dom?.shell && viewEl && ui.dom.shell.parentElement !== viewEl) {
      viewEl.replaceChildren(ui.dom.shell);
    }
    if (!ui.shown) {
      clearTimeout(ui.pollTimer);
      ui.pollTimer = null;
    }
  }

  function draftTargetPlanId() {
    for (const [planId, draft] of ui.editDrafts) {
      const plan = ui.plans.find((p) => p.id === planId);
      if (isEditDraftDirty(plan, draft)) return planId;
    }
    for (const [planId, text] of ui.promptDrafts) {
      if (String(text ?? "").trim() && ui.plans.some((p) => p.id === planId)) return planId;
    }
    for (const [key, text] of ui.subTitleDrafts) {
      const sep = key.indexOf(":");
      if (sep < 0) continue;
      const planId = key.slice(0, sep);
      const subId = key.slice(sep + 1);
      const sub = ui.plans.find((p) => p.id === planId)?.subIssues?.find((s) => s.id === subId);
      if (sub && String(text ?? "").trim() !== sub.title) return planId;
    }
    return null;
  }

  return {
    show() {
      unmountEmbedded();
      ui.shown = true;
      document.body.classList.add("plan-mode");
      if (viewEl) viewEl.hidden = false;
      if (sidebarEl) sidebarEl.hidden = false;
      render();
      if (!ui.loaded || ui.dirtyWhenHidden) {
        ui.dirtyWhenHidden = false;
        void load({ background: ui.loaded });
      } else {
        const settingsView = getSettingsView?.();
        if (settingsView?.settings) models.request(settingsView.settings);
        syncPoll();
      }
    },
    hide() {
      ui.shown = false;
      clearTimeout(ui.pollTimer);
      ui.pollTimer = null;
      document.body.classList.remove("plan-mode");
      if (viewEl) viewEl.hidden = true;
      if (sidebarEl) sidebarEl.hidden = true;
    },
    mountEmbedded,
    unmountEmbedded,
    isEmbedded: () => ui.embeddedHost !== null,
    isShown: () => ui.shown,
    draftTargetPlanId,
    toggleThread() {
      setThreadOpen(!ui.threadOpen);
    },
    openCreateDialog,
    openForIssue,
    sessions: () => ui.plans,
    selectPlan(planId) {
      ui.selectedGateId = null;
      ui.selectedId = planId;
      if (isRendered()) render();
    },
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
      if (isRendered()) {
        const settingsView = getSettingsView?.();
        if (settingsView?.settings) models.request(settingsView.settings);
        render();
      }
    },
    hasDraft() {
      for (const [planId, draft] of ui.editDrafts) {
        const plan = ui.plans.find((p) => p.id === planId);
        if (isEditDraftDirty(plan, draft)) return true;
      }
      for (const [planId, text] of ui.promptDrafts) {
        if (String(text ?? "").trim() && ui.plans.some((p) => p.id === planId)) return true;
      }
      const pendingGates = getPendingGates?.() ?? [];
      for (const [pipeId, draft] of ui.gateDrafts) {
        if (
          pendingGates.some((g) => g.id === pipeId) &&
          (String(draft?.extra ?? "").trim() || String(draft?.feedback ?? "").trim())
        ) {
          return true;
        }
      }
      for (const [key, text] of ui.subTitleDrafts) {
        const sep = key.indexOf(":");
        if (sep < 0) continue;
        const planId = key.slice(0, sep);
        const subId = key.slice(sep + 1);
        const sub = ui.plans.find((p) => p.id === planId)?.subIssues?.find((s) => s.id === subId);
        if (sub && String(text ?? "").trim() !== sub.title) return true;
      }
      return false;
    },
    revealDraft() {
      const root = ui.embeddedHost ?? viewEl;
      for (const [planId, draft] of ui.editDrafts) {
        const plan = ui.plans.find((p) => p.id === planId);
        if (isEditDraftDirty(plan, draft)) {
          ui.selectedGateId = null;
          ui.selectedId = planId;
          ui.editorMode = "edit";
          render();
          root?.querySelector(".plan-edit-card input, .plan-edit-card textarea")?.focus();
          return;
        }
      }
      for (const [planId, text] of ui.promptDrafts) {
        if (String(text ?? "").trim() && ui.plans.some((p) => p.id === planId)) {
          ui.selectedGateId = null;
          ui.selectedId = planId;
          setThreadOpen(true);
          render();
          root?.querySelector(".plan-composer textarea")?.focus();
          return;
        }
      }
      const pendingGates = getPendingGates?.() ?? [];
      for (const [pipeId, draft] of ui.gateDrafts) {
        if (!pendingGates.some((g) => g.id === pipeId)) continue;
        const hasExtra = Boolean(String(draft?.extra ?? "").trim());
        const hasFeedback = Boolean(String(draft?.feedback ?? "").trim());
        if (hasExtra || hasFeedback) {
          ui.selectedGateId = pipeId;
          render();
          const key = hasFeedback ? `gate-feedback:${pipeId}` : `gate-extra:${pipeId}`;
          root?.querySelector(`[data-focus-key="${CSS.escape(key)}"]`)?.focus();
          return;
        }
      }
      for (const [key, text] of ui.subTitleDrafts) {
        const sep = key.indexOf(":");
        if (sep < 0) continue;
        const planId = key.slice(0, sep);
        const subId = key.slice(sep + 1);
        const sub = ui.plans.find((p) => p.id === planId)?.subIssues?.find((s) => s.id === subId);
        if (sub && String(text ?? "").trim() !== sub.title) {
          ui.selectedGateId = null;
          ui.selectedId = planId;
          render();
          root
            ?.querySelector(`[data-focus-key="${CSS.escape(`plan-sub-title:${planId}:${subId}`)}"]`)
            ?.focus();
          return;
        }
      }
    },
    syncGates() {
      syncActiveBadge();
      if (ui.shown) render();
    },
    selectGate(pipelineId) {
      ui.selectedGateId = pipelineId;
      if (ui.shown) render();
    },
  };
}
