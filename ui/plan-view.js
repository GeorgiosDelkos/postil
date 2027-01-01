// A plan as one page of its item: the state on top, what it holds behind an icon each (the
// document, its editor, the judge, the issues, the talk with the planner), and the dock to talk,
// judge and publish.

import { confirmPill, hero, peekRow, pill } from "./cockpit-parts.js";
import { countText, el, errorText, keepFocus, webUrl } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { forgetArmed } from "./second-click.js";
import { carriedEffort, effortAsk, effortView, effortWord } from "./effort.js";
import { itemFrame, linksKey } from "./item-frame.js";
import { fillMarkdown } from "./markdown-view.js";
import { openNewSheet } from "./new-sheet.js";
import { planActions, sendJson } from "./plan-actions.js";
import { planAgents, plannerField } from "./plan-agents.js";
import { planDock } from "./plan-dock.js";
import {
  PLAN_QUICK_ACTIONS,
  editorDraft,
  hasActivePlanRun,
  isPlanReadyToPublish,
  planStart,
  planTag,
  publishedTitle,
  splitRemainder,
  turnState,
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
  // Where issue `number` of a repository stands, as the Hub last read it (hub-model.js).
  issueStanding = () => null,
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
    deleting: new Set(),
    // The plans deleted here: the server gives no other plan the id of one.
    deleted: new Set(),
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
      render();
    },
    onError: () => {},
  });

  const agents = planAgents({ onChange: () => render() });
  const { plannerOf } = agents;

  const issueStandings = (plan) => (number) => issueStanding(plan.repoPath, number);

  const actions = planActions({
    ui,
    upsertPlan,
    syncActiveBadge,
    syncPoll,
    turnState,
    editDraftFor,
    isEditDraftDirty,
    isBusy,
    render,
    reread: () => void load({ background: true }),
    issueStandings,
    onLaunchLane,
    onError,
    onNotice,
  });
  const { deletePlan, handoffBusy, queuePlanPatch, sendTurn, triggerJudge } = actions;
  const { peeksOf } = planParts({
    ui,
    mdOptsFor,
    showPart,
    editDraftFor,
    isEditStale,
    queuePlanPatch,
    isBusy,
    plannerOf,
    sendTurn,
    onOpenHubIssue,
    render,
  });
  const { drawDock } = planDock({
    ui,
    models,
    getSettingsView,
    dockLinks,
    agents,
    pickModel,
    pickEffort,
    partOf,
    showPart,
    render,
    isBusy,
    isEditStale,
    issueStandings,
    actions,
  });

  // Asks for the models of the settings' agents, and for the effort of the planner's.
  function askModels(plan) {
    const settings = getSettingsView?.()?.settings;
    if (!settings) return;

    const { agent, model } = plannerOf(plan);
    if (!agent) return;

    const { customAgents } = settings;
    models.request({ enabledAgents: [agent], customAgents }, effortAsk([{ name: agent, model }]));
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

  // The level picked for `plan`'s planner, null for Auto. It is of the agent and model shown.
  function pickEffort(plan, { agent, model }, effort) {
    void queuePlanPatch(plan.id, () => {
      ui.effortUnsure.delete(plan.id);

      return { agent, model, effort };
    });
  }

  // Drops each level carried to a model that turned out not to offer it.
  function settleEfforts() {
    for (const id of ui.effortUnsure) {
      void queuePlanPatch(id, (latest) => {
        if (!ui.effortUnsure.has(id)) return null;

        const { agent, model } = plannerOf(latest);
        const view = effortView(models.models[agent], model);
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
    // An answer that comes after its plan was deleted, as of a save, does not bring it back.
    if (!plan?.id || ui.deleted.has(plan.id)) return;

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

    ui.loadPromise = readPlans(background);

    return ui.loadPromise;
  }

  async function readPlans(background) {
    ui.refreshing = true;
    const epochAtStart = ui.loadEpoch;
    try {
      const response = await fetch("api/plans");
      const text = await response.text();
      if (!response.ok) throw new Error(text || `Failed to load plans (${response.status})`);

      // Discard stale poll response if a local mutation happened while this GET was in flight.
      if (ui.loadEpoch !== epochAtStart) return;
      if (background && text === ui.lastJson) return;

      ui.lastJson = text;
      const data = JSON.parse(text);
      ui.plans = Array.isArray(data?.plans) ? data.plans : [];
      ui.ghAvailable = data?.ghAvailable !== false;
      ui.loaded = true;
      syncActiveBadge();
      render();
    } catch (error) {
      if (!background) onError?.(errorText(error));
    } finally {
      // Also after a transient error, so active plans keep syncing.
      syncPoll();
      ui.refreshing = false;
      ui.loadPromise = null;
      if (ui.refreshAgain) {
        ui.refreshAgain = false;
        void load({ background: true });
      }
    }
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

  // Whether a turn of `plan` runs, or was just asked for.
  function isBusy(plan) {
    return Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
  }

  // Whether the judge's word is still the last one: a plan written again since has no verdict.
  function isJudged(plan) {
    const last = (plan.turns ?? []).findLast((turn) => turn.role !== "user" && !turn.error);
    return Boolean(plan.judge) && last?.role !== "planner";
  }

  function showPart(plan, key) {
    ui.parts.set(plan.id, key ?? "");
    render();
  }

  function editDraftFor(plan) {
    const now = editorDraft(plan);
    const was = plan.document ?? null;
    const kept = ui.editDrafts.get(plan.id);
    if (kept && isEditDraftDirty(kept)) return kept;

    // One nothing was typed in follows the plan, which the planner may have changed since, also
    // where its boxes read the same.
    if (kept && !differs(kept.base, now)) {
      kept.was = was;

      return kept;
    }

    // `base` is the plan as it was when the draft was begun, and `was` its document.
    const draft = { ...now, base: now, was };
    ui.editDrafts.set(plan.id, draft);

    return draft;
  }

  const differs = (base, draft) => Object.keys(base).some((key) => draft[key] !== base[key]);

  function isEditDraftDirty(draft) {
    return Boolean(draft) && differs(draft.base, draft);
  }

  // Whether `plan` is no longer the one its edit, with something typed in, began from: the server
  // refuses to write over it. Not while that very edit is being saved.
  function isEditStale(plan) {
    const draft = ui.editDrafts.get(plan.id);
    if (!isEditDraftDirty(draft) || ui.savingEdit.has(plan.id)) return false;

    return turnState({ document: draft.was }).document !== turnState(plan).document;
  }

  // What the card of `plan` says of it, and how it looks (`hero`).
  function stateOf(plan) {
    if (plan.activeRunId) {
      return { tone: "work", title: liveTitle(plan), busy: true, agent: plannerOf(plan).agent };
    }
    if (plan.lastError) {
      const who = plan.lastErrorRole === "judge" ? "judge" : "planner";

      return { tone: "fail", icon: "alertCircle", title: `The ${who} stopped` };
    }
    const left = splitRemainder(plan).length;
    if (left > 0) {
      return { tone: "you", icon: "issue", title: `${countText(left, "issue")} still to publish` };
    }
    const onGithub = publishedTitle(plan);
    if (onGithub) return { tone: "done", title: onGithub };
    if (isJudged(plan) && plan.judge.verdict !== "approve") {
      return { tone: "you", icon: "scale", title: "The judge asks for changes" };
    }
    if (isPlanReadyToPublish(plan)) return { tone: "you", title: "The plan is ready" };
    // Asked first, or told something: what it said waits in the talk.
    if (!plan.document && plan.turns?.at(-1)?.role === "planner") {
      return { tone: "you", icon: "ask", title: "The planner answered" };
    }

    return { tone: "rest", title: "No plan yet" };
  }

  function buildHead(plan) {
    const source = plan.sourceIssue;
    const steps = plan.document?.steps?.length ?? 0;
    const sub = [
      planTag(plan.id),
      steps > 0 && countText(steps, "step"),
      source && sourceLink(source),
      ...(plan.labels ?? []).slice(0, 3),
    ];
    const end = [];
    if (plan.lastError && !plan.activeRunId) {
      const isJudge = plan.lastErrorRole === "judge";
      const last = (plan.turns ?? []).findLast((turn) => turn.role === "user");
      if (isJudge || last?.prompt) {
        const retry = () => {
          if (isJudge) void triggerJudge(plan);
          else void sendTurn(plan, last.prompt, { split: Boolean(last.split) });
        };
        const disabled = ui.startingTurn.has(plan.id);
        end.push(
          pill("Retry", retry, { tone: "plan", icon: "refresh", key: "plan-retry", disabled }),
        );
      }
    }

    // Here and not in the dock's drawer: one that failed, or is not wanted, is to be got rid of
    // at sight. One at work is stopped first.
    if (!plan.activeRunId) {
      end.push(
        confirmPill("Delete", () => void deletePlan(plan), {
          icon: "trash",
          disabled: isBusy(plan) || handoffBusy(plan),
          key: `plan-delete:${plan.id}`,
          ...confirmOf.planDelete(plan.repoPath, plan.id),
        }),
      );
    }

    const head = hero({ icon: "plan", ...stateOf(plan), sub, end });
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

  function render() {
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
      ui.deleting.has(plan.id),
      ui.startingTurn.has(plan.id),
      [...(ui.selectedProposals.get(plan.id) ?? [])],
      ui.modelsSeq,
      plannerOf(plan),
      agents.missing(),
      planStart(plan, issueStandings(plan)),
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
    // Another part starts at its top, not as far down as the one before it was read.
    const shown = `${plan.id}:${partOf(plan)}`;
    const scroll = ui.lastShown === shown ? dom.detailBody.scrollTop : 0;
    ui.lastShown = shown;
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

  // Makes the plan `asked` for on the server, and keeps it.
  async function createPlan(asked) {
    const created = await sendJson("api/plans", asked);
    upsertPlan(created);

    return created;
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
      const planner = plannerField({
        customAgents: getSettingsView?.()?.settings?.customAgents,
        pick: typed.pick,
      });
      createDialogEl.addEventListener("close", planner.close, { once: true });
      openNewSheet({
        dialog: createDialogEl,
        kind: "plan",
        planner,
        repos,
        ...typed,
        repo: initialRepo,
        switchKind: canCreateIssue() ? newIssue : null,
        async create({ repo, title, body, labels, pick, start }) {
          const goal = body.trim();
          const created = await createPlan({
            repoPath: repo,
            repoName: repos.find((r) => r.path === repo)?.name ?? "",
            title,
            goal,
            labels,
            ...pick,
          });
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

  function findForIssue(repoPath, number) {
    return (
      ui.plans.find((p) => p.repoPath === repoPath && p.sourceIssue?.number === number) ?? null
    );
  }

  async function openForIssue(item) {
    if (!item?.repoPath) return;

    const issueKey = `${item.repoPath}#${item.number}`;
    if (ui.openingIssues.has(issueKey)) return;

    ui.openingIssues.add(issueKey);
    try {
      for (let attempt = 0; attempt < 2 && !ui.loaded; attempt += 1) {
        await load();
      }

      if (!ui.loaded) {
        onError?.(
          "Could not load existing planning sessions. Try again before creating a new plan.",
        );

        return;
      }

      const existing = findForIssue(item.repoPath, item.number);
      if (existing) {
        render();

        return existing;
      }

      const title = item.title || `Issue #${item.number}`;
      const created = await createPlan({
        repoPath: item.repoPath,
        repoName: item.repoName ?? "",
        title,
        goal: item.body || "",
        labels: item.labels ?? [],
        sourceIssue: { number: item.number, title, url: item.url || "", role: "source" },
      });
      render();

      return created;
    } catch (error) {
      onError?.(errorText(error));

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
    if (hostChanged) agents.reload();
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
    isEmbedded: isRendered,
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
    findForIssue,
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
      if (isRendered()) agents.reload();
      render();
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
