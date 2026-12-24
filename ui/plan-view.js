// A plan as one page of its item: the state on top, what it holds behind an icon each (the
// document, its editor, the judge, the issues, the talk with the planner), and the dock to talk,
// judge and publish.

import { hero, peekRow, pill } from "./cockpit-parts.js";
import { el, keepFocus, webUrl } from "./dom.js";
import { forgetArmed } from "./second-click.js";
import { carriedEffort, effortAsk, effortView, effortWord } from "./effort.js";
import { itemFrame, linksKey } from "./item-frame.js";
import { fillMarkdown } from "./markdown-view.js";
import { openNewSheet } from "./new-sheet.js";
import { fetchJson, planActions } from "./plan-actions.js";
import { planDock } from "./plan-dock.js";
import {
  PLAN_QUICK_ACTIONS,
  formatStepsForEditor,
  hasActivePlanRun,
  isPlanReadyToPublish,
  planTag,
  primaryPublishedIssue,
} from "./plan-helpers.js";
import { planParts } from "./plan-parts.js";
import { modelReports } from "./settings-requests.js";

const PLAN_POLL_MS = 1200;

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

  const actions = planActions({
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
  });
  const { queuePlanPatch, sendTurn, triggerJudge } = actions;
  const { peeksOf } = planParts({
    ui,
    mdOptsFor,
    showPart,
    editDraftFor,
    queuePlanPatch,
    sendTurn,
    onOpenHubIssue,
    render,
  });
  const { drawDock } = planDock({
    ui,
    models,
    getSettingsView,
    dockLinks,
    plannerOf,
    pickModel,
    pickEffort,
    partOf,
    showPart,
    render,
    actions,
  });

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
