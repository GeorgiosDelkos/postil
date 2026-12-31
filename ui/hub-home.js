// The Hub's home: the lanes of its timeline (line-view.js), or the same ones as cards on a board
// (board-view.js), what it says when none waits, its dock,
// the way to the next thing that waits, and what the palette finds in the Hub.

import { iconButton } from "./cockpit-parts.js";
import { el, keepFocus, plainButton } from "./dom.js";
import { autopilotDockLabel, autopilotWaiting, autopilotWaitingTone } from "./autopilot-says.js";
import { byRepository } from "./line-groups.js";
import {
  laneOf,
  laneOfRuns,
  laneTag,
  lanesOf,
  markUnposted,
  nextLabel,
  nextLanes,
} from "./line-model.js";
import { confirmOf } from "./confirm-keys.js";
import { unpostedReviews } from "./pr-own-review.js";
import { actOnSecondClick } from "./second-click.js";
import { saveChoice } from "./storage.js";
import { uiIcon } from "./ui-icons.js";

export const RANGE_KEY = "postil.lineRange";
export const ONLY_MINE_KEY = "postil.lineOnlyMine";
export const HOME_VIEW_KEY = "postil.homeView";

export function hubHome({
  ui,
  clearDone,
  getActiveRepoPath,
  getRunsMain,
  gatherRunsForModel,
  buildModel,
  writingLanes,
  render,
  load,
  showSelf,
  openSheet,
  openMenu,
  openPalette,
  chooseFolderForHub,
  openCreateIssueDialog,
  newPlan,
  openLane,
  selectStageForItem,
  showHomeView,
}) {
  // Gives the focus to the home's Next, else its first lane, else its New.
  function focusHome(dom) {
    const target =
      dom.homeDock.querySelector(".dock-main:not(:disabled)") ??
      dom.home.querySelector("[data-unified-id]") ??
      dom.homeDock.querySelector('[data-focus-key="dock-new"]');
    target?.focus({ preventScroll: true });
  }

  // The first lane waiting for the engineer, after the item on screen when that waits too:
  // Space, the dock's Next (here, in Code and on the Map) and a sheet's opener that leaves Space
  // to the Hub all step in nextLanes' order, an answer first in any repository (#321).
  function nextLane() {
    const waiting = nextLanes(ui.lanes);
    const at = waiting.findIndex((lane) => lane.id === ui.selectedId);
    return waiting[(at + 1) % waiting.length] ?? null;
  }

  function wireClear(button, lane) {
    const id = lane.node.meta?.pipelineId ?? lane.node.meta?.threadId;
    const name = (text) => {
      button.title = text;
      button.setAttribute("aria-label", `${text}: ${lane.title}`);
    };
    const disarm = () => {
      button.classList.remove("armed");
      name("Delete it and its logs from disk (click twice)");
    };
    disarm();
    actOnSecondClick(button, {
      ...confirmOf.laneClear(id),
      arm() {
        button.classList.add("armed");
        name("Click again to delete");
      },
      disarm,
      async act() {
        disarm();
        button.disabled = true;
        try {
          await clearDone(id, lane.title);
        } finally {
          // Gone with its lane if it worked; to be tried again if not.
          button.disabled = false;
        }
      },
    });
  }

  function currentLanes(model, nowMs) {
    const runById = new Map(gatherRunsForModel().map((run) => [run?.id, run]));
    const tree = getActiveRepoPath?.() ? getRunsMain?.()?.inboxData?.().tree : null;
    const done = tree?.done ?? [];
    const shown = new Set(
      model.flatItems.flatMap((item) => [item.pipeline?.id, item.threadId]).filter(Boolean),
    );
    const idOf = (node) => node.meta?.pipelineId ?? node.meta?.threadId ?? node.key.split(":")[1];
    let finished = done.filter((node) => !shown.has(idOf(node)));
    if (finished.length > 0) {
      // One that could not be opened has no lane: its project's items are not shown, or a newer
      // try at the same item took its place.
      const all = buildModel(
        nowMs,
        finished.map((node) => node.key),
      );
      const opens = new Set(
        all.flatItems.flatMap((item) => [
          item.pipeline?.id,
          item.prReviewPipeline?.id,
          item.threadId,
        ]),
      );
      finished = finished.filter((node) => opens.has(idOf(node)));
    }

    // What the tree left out of `done` for being older than the latest few.
    ui.doneCount = finished.length + Math.max(0, (tree?.doneCount ?? 0) - done.length);
    const lanes = writingLanes().concat(lanesOf(model, { done: finished, runById, nowMs }));
    markUnposted(lanes, unpostedReviews());

    // In the order the timeline draws them, which breaks ties in the order Space steps in.
    return manyRepos() ? byRepository(lanes, openRepoName()) : lanes;
  }

  const manyRepos = () => (ui.data?.repos ?? []).filter((repo) => repo.selected).length > 1;
  const openRepoName = () =>
    ui.data?.repos?.find((repo) => repo.path === getActiveRepoPath?.())?.name ?? "";

  // How it is with the timeline when nothing on it waits: only GitHub read without an error
  // says that all is clear. `act` is what helps, or null.
  function lineState() {
    const repos = ui.data?.repos ?? [];
    const broken = repos.find((repo) => repo.selected && repo.error);
    const say = (tone, icon, title, text = "", act = null) => ({ tone, icon, title, text, act });
    const choose = { icon: "layers", label: "Repositories", run: () => openSheet("repos") };
    const unread = ui.failedReads.get("hub");
    if (!ui.data && unread !== undefined) {
      const again = { icon: "refresh", label: "Try again", run: () => void load() };

      return say("fail", "alertCircle", "Could not read the Hub", unread, again);
    }

    if (!ui.data || ui.data.syncing) {
      return say("work", "refresh", "Reading GitHub…");
    }

    if (repos.length === 0) {
      const add = { icon: "plus", label: "Add repository", run: () => chooseFolderForHub() };
      const text = "Its issues and pull requests appear here.";

      return say("work", "layers", "Add a repository", text, add);
    }

    if (!repos.some((repo) => repo.selected)) {
      return say("work", "layers", "No repository is shown", "", choose);
    }

    if (broken) {
      return say("fail", "alertCircle", `Could not read ${broken.name}`, broken.error, choose);
    }

    if (ui.data.ghScanning) return say("work", "refresh", "Reading GitHub…");
    if (!ui.data.ghAvailable) return say("fail", "alertCircle", "GitHub could not be read");

    return say("work", "check", "All clear", "Nothing needs you.");
  }

  // What the timeline shows where what waits would stand, when nothing does.
  function calmNode() {
    const state = lineState();
    const node = el("div", "line-all-clear");
    // The board, whose cards say the rest, shows it beside them only for this.
    node.classList.toggle("is-pressing", state.tone === "fail" || state.act !== null);
    node.dataset.digest = JSON.stringify([state.title, state.text]);
    const orb = el("span", `orb tone-${state.tone}${state.icon === "refresh" ? " is-busy" : ""}`);
    orb.append(uiIcon(state.icon));
    node.append(orb, el("strong", "", state.title), el("span", "", state.text));
    if (state.act) {
      const button = plainButton("pill is-main");
      button.append(uiIcon(state.act.icon), el("span", "", state.act.label));
      button.addEventListener("click", state.act.run);
      node.append(button);
    }

    return node;
  }

  function renderHome(dom) {
    ui.headDigest = null;
    ui.noticeDigest = null;
    ui.wbDigest = null;
    ui.lastStageKey = null;
    dom.showView(ui.homeView).render(ui.lanes, {
      rangeId: ui.rangeId,
      onlyMine: ui.onlyMine,
      manyRepos: manyRepos(),
      openRepo: openRepoName(),
      repos: (ui.data?.repos ?? []).filter((repo) => repo.selected).map((repo) => repo.name),
      calm: calmNode(),
      doneCount: ui.doneCount,
    });
    renderHomeDock(dom);
  }

  const canIssue = () =>
    Boolean(ui.data?.repos?.some((repo) => repo.exists) && ui.data?.ghAvailable);

  function newMenu(button) {
    const box = button.getBoundingClientRect();
    const actions = [
      {
        label: "New issue",
        icon: uiIcon("issue"),
        run: () => openCreateIssueDialog(),
        disabled: !canIssue(),
      },
    ];
    if (newPlan) {
      actions.push({ label: "New plan", icon: uiIcon("plan"), run: () => newPlan() });
    }

    // Over the button: the menu is moved up by what it would cross of the window's bottom.
    openMenu(box.left, box.top - 8 - actions.length * 32 - 16, actions);
  }

  function paletteButton() {
    const button = plainButton("dock-find");
    button.title = "Find or do anything (⌘K)";
    button.dataset.focusKey = "dock-find";
    // Too narrow for its words, it says only Find, never a cut "Find …" (#376).
    button.append(
      el("span", "dock-find-long", "Find or do anything"),
      el("span", "dock-find-short", "Find"),
      el("kbd", "", "⌘K"),
    );
    button.addEventListener("click", () => openPalette());

    return button;
  }

  // The lane of the item on screen, while it waits for the engineer somewhere the page does not
  // show: at another stage, or at this one while a part of it is open (`away`, a run opened
  // from the stage's work). The dock's main action then leads back there, never to another item.
  function ownLane(away = false) {
    const shown = ui.shownStage;
    if (!ui.shown || !shown || shown.id !== ui.selectedId) return null;

    const { lane } = shown;
    if (lane.group !== "you") return null;

    return lane.stage !== shown.stageId || away ? lane : null;
  }

  // What the dock's way to the next lane shows of it, for a digest. `away` and `showing` are as
  // for `nextButton`.
  function nextKey({ away = false, showing = null } = {}) {
    if (showing) {
      const lane = laneOfRuns(ui.lanes, showing);

      return ["showing", lane && [lane.id, lane.ask, lane.tone, lane.title]];
    }

    const own = ownLane(away);
    if (own) return ["own", own.id, own.stage, own.ask, own.tone];

    const next = nextLane();

    return next ? [next.id, next.ask, next.tone, next.title] : lineState().title;
  }

  function renderHomeDock(dom) {
    const ap = ui.autopilot;
    const apState = !ap?.enabled ? "off" : ap.paused ? "paused" : "active";
    const label = autopilotDockLabel(ap);
    const waiting = autopilotWaiting(ap);
    const tone = autopilotWaitingTone(ap);
    const digest = JSON.stringify([ui.onlyMine, apState, label, waiting, tone, nextKey()]);
    if (digest === dom.homeDock.dataset.digest) return;

    dom.homeDock.dataset.digest = digest;

    const tools = el("div", "dock-tools");
    const add = iconButton("plus", "New", () => newMenu(add));
    add.classList.add("hub-new-btn");
    add.dataset.focusKey = "dock-new";
    const mine = iconButton("target", "Only what needs you", () => {
      ui.onlyMine = !ui.onlyMine;
      saveChoice(ONLY_MINE_KEY, String(ui.onlyMine));
      render();
    });
    mine.dataset.focusKey = "dock-mine";
    mine.setAttribute("aria-pressed", String(ui.onlyMine));
    const auto = iconButton("bolt", "", () => openSheet("autopilot"), { kind: "auto" });
    auto.classList.add("hub-autopilot-btn");
    auto.dataset.focusKey = "dock-auto";
    auto.dataset.state = apState;
    // What waits in the queue is counted on the button, as it starts on no click of it.
    if (waiting > 0) auto.append(el("span", `dock-count num tone-${tone}`, String(waiting)));
    auto.title = label;
    auto.setAttribute("aria-label", label);
    tools.append(add, mine, auto);

    const acts = el("div", "dock-acts");
    acts.append(nextButton());
    keepFocus(dom.homeDock, () => dom.homeDock.replaceChildren(tools, paletteButton(), acts));
  }

  // The dock's main action where nothing on screen has one of its own: the next thing that
  // waits for the engineer. With `showing`, the ids of the runs whose changes are on screen in
  // Code, it leads to their own item, whatever else waits.
  function nextButton({ away = false, showing = null } = {}) {
    const go = plainButton("pill dock-main");
    go.dataset.focusKey = "dock-main";
    if (showing) {
      const lane = laneOfRuns(ui.lanes, showing);
      const said = lane ? nextLabel(lane, { manyRepos: manyRepos() }) : "Back to the Hub";
      if (lane?.group === "you") go.classList.add("is-hot", `tone-${lane.tone}`);
      go.append(el("span", "", said), uiIcon("arrowRight"));
      go.title = lane ? `${said}: ${lane.title}` : "";
      go.addEventListener("click", () => {
        showSelf();
        if (lane) openLane(lane);
      });

      return go;
    }

    const own = ownLane(away);
    if (own) {
      go.classList.add("is-hot", `tone-${own.tone}`);
      go.append(el("span", "", own.ask), uiIcon("arrowRight"));
      go.title = [own.stageTitle, own.why].filter(Boolean).join(": ");
      go.addEventListener("click", () => selectStageForItem(own.id, own.stage));

      return go;
    }

    const next = nextLane();

    // Seen from Code or the Map, what it opens is in the Hub.
    const here = (act) => () => {
      if (!ui.shown) showSelf();
      act();
    };
    if (next && (next.id !== ui.selectedId || !ui.shown)) {
      go.classList.add("is-hot", `tone-${next.tone}`);
      const said = nextLabel(next, { manyRepos: manyRepos() });
      go.append(el("span", "", said), uiIcon("arrowRight"));
      // The dock may have to cut the label: the hover text has it whole.
      go.title = `${said}: ${next.title}${ui.shown ? " (space)" : ""}`;
      go.addEventListener(
        "click",
        here(() => openLane(next)),
      );
    } else {
      // The item on screen may be the one thing that waits.
      const state = next ? null : lineState();
      go.classList.add("is-calm");
      go.disabled = !state?.act;
      go.title = state?.text ?? "";
      if (state) go.append(uiIcon(state.act?.icon ?? state.icon));
      go.append(el("span", "", state?.act?.label ?? state?.title ?? "Nothing else"));
      if (state?.act) go.addEventListener("click", here(state.act.run));
    }

    return go;
  }

  // What else a lane is found by.
  function searchWords(lane) {
    const { item, repoName } = lane;
    const words = [
      `${repoName ?? ""} ${laneTag(lane)}`,
      item?.hubItem?.priority,
      ...(item?.hubItem?.labels ?? []),
    ];
    words.push(item?.hubItem?.headRef, item?.hubItem?.author, item?.plan?.document?.goal);
    words.push(...(item?.hubItem?.assignees ?? []));
    for (const note of item?.openNotes ?? []) words.push(note.path, note.text);

    return words.filter((word) => typeof word === "string").join(" ");
  }

  // What the palette finds in the Hub: the work first, then what can be done.
  function paletteEntries() {
    const model = buildModel();
    // Where a lane's work came from is found by that lane.
    const lanes = currentLanes(model, Date.now()).filter((lane) => !lane.source);
    const icons = { pr: "pr", plan: "plan", thread: "terminal", "open-notes": "note" };
    const run = (action) => () => {
      if (!ui.shown) showSelf();
      action();
    };

    // A pull request its issue speaks for has no lane, and is found by its own name.
    const held = new Set(lanes.map((lane) => lane.id));
    for (const item of model.flatItems) if (!held.has(item.id)) lanes.push(laneOf(item));
    const many = manyRepos();
    const work = lanes.map((lane, index) => ({
      id: lane.id,
      icon: icons[lane.kind] ?? "issue",
      label: lane.title,
      // With more than one repository, "#7" alone may be of any.
      place: many ? lane.repoName : null,
      tag: laneTag(lane),
      words: searchWords(lane),
      quiet: index >= 4,
      run: run(() => openLane(lane)),
    }));
    const acts = [
      canIssue() && {
        id: "new-issue",
        icon: "issue",
        label: "New issue",
        run: () => openCreateIssueDialog(),
      },
      newPlan && { id: "new-plan", icon: "plan", label: "New plan", run: () => newPlan() },
      { id: "repos", icon: "layers", label: "Repositories", run: () => openSheet("repos") },
      {
        id: "autopilot",
        icon: "bolt",
        kind: "auto",
        label: "Autopilot",
        run: () => openSheet("autopilot"),
      },
      {
        id: "activity",
        icon: "bell",
        label: "Activity",
        quiet: true,
        run: () => openSheet("events"),
      },
      ui.homeView === "board"
        ? {
            id: "timeline-view",
            icon: "timeline",
            label: "Show as timeline",
            run: () => showHomeView("timeline"),
          }
        : {
            id: "board-view",
            icon: "board",
            label: "Show as board",
            run: () => showHomeView("board"),
          },
      { id: "sync", icon: "refresh", label: "Sync", quiet: true, run: () => load({ sync: true }) },
    ];

    return [...work, ...acts.filter(Boolean).map((entry) => ({ ...entry, run: run(entry.run) }))];
  }

  return {
    focusHome,
    nextLane,
    wireClear,
    currentLanes,
    renderHome,
    paletteButton,
    nextKey,
    nextButton,
    paletteEntries,
  };
}
