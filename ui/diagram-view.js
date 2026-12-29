// The map: the analysis's diagrams (`GET api/analysis`, src/analysis.rs) drawn as SVG in the
// pane left of the code, with pan, zoom, search, the keyboard, and the dialog a node opens
// (docs/review-assist.md, "What the engineer sees"). ui/diagram.js has the rules, and
// the other diagram-*.js files the parts around the diagram.
//
// The layout library, dagre (ui/vendor/dagre.LICENSE), is loaded by one script element the first
// time the map opens or a Markdown flowchart is drawn (dagre.js, `loadDagre`), so a window that
// does neither never loads it. Every label, summary and detail is an agent's text: it is set
// as text, and the detail through the Markdown subset (markdown-view.js, `fillMarkdown`), never
// as HTML.

import { dagreCard, emptyCard, errorCard, noFlowCard, textCard } from "./diagram-cards.js";
import { diagramChange } from "./diagram-change.js";
import { diagramFlows } from "./diagram-flows.js";
import { diagramHighlight } from "./diagram-highlight.js";
import { nodeDialog } from "./diagram-node-dialog.js";
import { edgeLine, groupBox, mapLegend, nodeCard } from "./diagram-nodes.js";
import { layoutPart, nearPart, READABLE } from "./diagram-near.js";
import { diagramPan } from "./diagram-pan.js";
import { diagramPeek } from "./diagram-peek.js";
import { diagramRun } from "./diagram-run.js";
import { mapDefs, svgEl } from "./diagram-svg.js";
import { diagramUnmapped } from "./diagram-unmapped.js";
import { layoutDiagram, shownBeside } from "./diagram-layout.js";
import { nodeAtLine } from "./diagram-marks.js";
import { nodeTouchesHunk } from "./diagram-touched.js";
import {
  arrowTarget,
  breadcrumb,
  childDiagram,
  diagramCounts,
  firstFound,
  searchNodes,
} from "./diagram.js";
import { loadDagre } from "./dagre.js";
import { backButton, el, isComposing, keepFocus, plainButton } from "./dom.js";
import { isLive } from "./run.js";
import { formatSlot } from "./settings.js";
import { uiIcon } from "./ui-icons.js";

// The width of the pane from which a diagram is laid out for a wide one, in CSS px: the map alone
// has more in every window, and beside the code it has less until its divider is dragged there.
const WIDE_PANE = 640;
// The same for a flow, whose rows of three cards are smaller than a column of them below this.
const WIDE_FLOW_PANE = 800;

// The kinds a diagram is, as the switcher names them.
const KINDS = [
  ["architecture", "Architecture"],
  ["user_flow", "User Flow"],
  ["flow", "Traces"],
];

// `mapEl` is the map's pane and `dialogEl` the node's `<dialog>`. `runs` is the run panel
// (run-panel.js), which follows the analysis runs, and `menu` the context menu
// (context-menu.js), which a right-click on a node opens. The callbacks:
// - `isAlone()` says whether the map has the window to itself, with no code beside it;
// - `settings()` gives the settings in effect, for the Analyzer's name;
// - `notes()` gives the notes, for those on a node's code;
// - `noteCard(note)` builds a note's card, as the tray draws it;
// - `showAnchor(anchor)` shows a code reference in the code pane, and a file not on the map as
//   a reference to the whole file;
// - `writeNote(anchor, intent)` writes a note ("change") or asks a question ("ask") on it;
// - `showChangesAt(from, to, match)` shows what runs `from` to `to` changed, scrolled to the
//   first hunk `match(file, hunk)` holds (changes-view.js, `show`);
// - `onChange()` follows a new analysis, another diagram opened, and the map shown or hidden,
//   which the stripes and chips in the code show (code-view.js, `decorateRow`);
// - `onError(text)` shows a failure.
export function diagramView({
  mapEl,
  dialogEl,
  runs,
  menu,
  isAlone,
  settings,
  notes,
  noteCard,
  showAnchor,
  writeNote,
  showChangesAt,
  onChange,
  onError,
}) {
  const view = {
    shown: false,
    // `GET api/analysis`: "loading" before the first read, "none" when there is no
    // analysis, "ready" with `data`, or "error" with the reason the file cannot be used.
    analysis: { status: "loading", data: null, error: null },
    // The layout library: "idle", "loading", "ready", or "failed" until Retry.
    dagre: window.dagre ? "ready" : "idle",
    kind: "architecture",
    diagramId: null,
    selected: null,
    search: "",
    // Pan and zoom per drawing (`drawn.key`), for the session.
    transforms: new Map(),
    // The analysis run this page started, followed until it ends, and the last one whose end
    // was read, so its analysis is read once.
    runId: null,
    settled: null,
    // What started that run, `{ route, request }`, for Retry.
    retry: null,
    // What the last check of HEAD found that the strip says (`check`): null, `{ state:
    // "diverged" }`, or `{ state: "blocked", reason }`. And the forced update the page was told
    // of, `{ run, commit }` with `commit` the short id it started at, or null: kept apart, so a
    // later check that finds nothing to do leaves "Updating after" on the strip while it runs.
    check: null,
    forced: null,
    // Uncommitted changes, for the empty state (`GET api/run/uncommitted`).
    uncommitted: null,
    // The code pane's line the map follows, `{ path, line }` with `line` 1-based, or null, and
    // the node of the drawn diagram that stands for it, ringed (`followCode`).
    code: null,
    codeNode: null,
    // The file the map beside the code shows the near part for (`partOf`): the code pane's last,
    // which stays while another is read. `isWhole` when the engineer asked for the whole diagram,
    // and `wholeFor` the file it is shown whole for, a node away from it having been asked for.
    file: null,
    isWhole: false,
    wholeFor: null,
    // The Flows list's box (`renderFlows`): where the flow asked for starts, `{ of, label }`
    // with `of` a node id or a path as `POST api/analysis` takes it, or null; why the page
    // refused the question, or null; and whether `focus` gives the box the focus, until it
    // loses it.
    flowOf: null,
    flowProblem: null,
    focusFlow: false,
    // A run's change map (`showChangeMap`), drawn in place of the repository's map: null, or
    // `{ status, from, to, error, analysis, touched }`, `status` "loading", "ready" or "error",
    // `analysis` placed at the run's fork (`GET api/analysis?at=`), and `touched` what the run's
    // diff touches there (diagram-touched.js, `touched`). `analysis` above stays the checkout's,
    // which the code's stripes and chips show, and which the code pane's lines are compared with.
    change: null,
    // The drawn diagram: its layout, the SVG's viewport group, the node elements by id, the
    // `part` of it drawn, or null for the whole, and the `key` of the two.
    drawn: null,
    // A node to centre once its diagram is drawn: `revealNode` asked for it while the layout
    // library or the analysis was still loading.
    pendingCentre: null,
    // The kind and diagram open when the change map was entered, `{ kind, diagramId }`,
    // restored on leaving it.
    beforeChange: null,
  };

  // Every read of the analysis is numbered as it is asked for, and one older than a reply
  // already applied is dropped, as the notes are (page-notes.js, `fetchNotes`).
  let analysisAsked = 0;
  let analysisShown = 0;
  let lastAnalysisRaw = null;

  // Layouts by diagram id and run, for the session (diagram-layout.js, `layoutDiagram`).
  const layouts = new Map();
  // How each diagram's cards were arranged when its pan and zoom were last set, by its id.
  const arranged = new Map();

  let loading = null;

  const header = el("header", "pane-header map-header");
  const tools = el("div", "map-tools");
  const flows = el("section", "map-flows");
  const unmapped = el("details", "map-unmapped");
  const strip = el("div", "map-run");
  const nearBar = el("div", "map-near");
  nearBar.hidden = true;
  const body = el("div", "map-body");
  body.tabIndex = -1;
  mapEl.replaceChildren(header, tools, flows, unmapped, strip, nearBar, body);

  // The toolbar's persistent controls (`renderTools`): built once and updated in place so
  // `.map-search` never loses focus or caret during refreshes or streaming updates.
  const kindsGroup = el("div", "map-kinds");
  kindsGroup.setAttribute("role", "group");
  kindsGroup.setAttribute("aria-label", "Diagram");
  const kindButtons = KINDS.map(([kind, name]) => {
    const button = plainButton("map-kind", name);
    button.addEventListener("click", () => showKind(kind));
    kindsGroup.append(button);

    return [kind, button];
  });
  const searchInput = el("input", "field map-search");
  searchInput.type = "search";
  searchInput.placeholder = "Find node  /";
  searchInput.setAttribute("aria-label", "Find a node");
  searchInput.addEventListener("input", () => {
    searchFor(searchInput.value);
  });
  searchInput.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Enter") {
      event.preventDefault();
      const diagram = view.drawn?.diagram ?? current();
      if (!diagram) return;

      const [first] = searchNodes(diagram, view.search);
      if (first) select(first, { show: false, centre: true });
    } else if (event.key === "Escape" && searchInput.value) {
      // Clears the search. An empty search lets Escape reach the page, which closes what is
      // open over the code but, from a text box, never stops the run (run.js, `escapeAction`).
      event.stopPropagation();
      searchInput.value = "";
      searchFor("");
    }
  });
  const updateButton = plainButton("button map-update", "Update");
  updateButton.title =
    "Asks the Analyzer again for the outdated nodes of this diagram, and to place the files not on it";
  updateButton.addEventListener("click", () => {
    const diagram = view.drawn?.diagram ?? current();
    if (diagram) startRun("api/analysis/update", { diagram: diagram.id });
  });
  let topPickerEl = null;
  let topPickerKey = null;
  tools.append(kindsGroup, searchInput);

  const pan = diagramPan({
    view,
    body,
    onDrag: () => {
      lastCardClick = null;
      dragged = true;
    },
    onResize: () => {
      if (!view.drawn) return;

      if (isDrawnRight()) renderNear(view.drawn.diagram);
      else drawDiagram(view.drawn.diagram);
    },
  });
  const {
    changeMapState,
    showChangeMap,
    leaveChange,
    leaveChangeMap,
    checkoutDiagram,
    checkoutNode,
    changeMark,
  } = diagramChange({ view, stopGlide: pan.stopGlide, ensureDagre, render, onChange });
  const { liveNodes, syncLive, syncRings, syncSelected, tabStop, dropHover } = diagramHighlight({
    view,
    body,
    runs,
    isPanning: pan.isPanning,
  });
  const { liveRun, divergedShown, startRun, analyzeDeeper, renderStrip, check } = diagramRun({
    view,
    strip,
    runs,
    diagrams,
    load,
    render,
    onError,
  });
  const { renderFlows, traceFrom, hasDraft, holdDraft, cancelDictation, focusFlowInput } =
    diagramFlows({
      view,
      flows,
      usable,
      topOf,
      liveRun,
      startRun,
      openDiagram,
      deleteDiagram,
      showKind,
      render,
      focus,
      onError,
    });
  const { unmappedOf, renderUnmapped } = diagramUnmapped({
    view,
    unmapped,
    showAnchor,
    showChangesAt,
  });
  const openNode = nodeDialog({
    view,
    dialogEl,
    notes,
    noteCard,
    showAnchor,
    writeNote,
    current,
    shownAnalysis,
    checkoutNode,
    checkoutDiagram,
    liveRun,
    openDiagram,
    analyzeDeeper,
    traceFrom,
  });

  const peek = diagramPeek({
    view,
    showCode,
    openNode,
    openDiagram,
    select: (id) => select(id, { show: true }),
    shownAnalysis,
    checkoutNode,
    onClosed: focusSelected,
  });

  // ---- Loading -----------------------------------------------------------------------------

  // Loads the layout library once. A failed load removes its script element, so Retry adds a
  // fresh one: WebKit does not run an element whose load failed again.
  function ensureDagre() {
    if (window.dagre) {
      view.dagre = "ready";

      return Promise.resolve();
    }

    if (loading) return loading;

    view.dagre = "loading";
    loading = loadDagre().then((dagre) => {
      view.dagre = dagre ? "ready" : "failed";
      loading = null;
      render();
    });
    render();

    return loading;
  }

  // Reads the analysis again and draws it. The selection stays while its node is still there.
  async function load() {
    await applyAnalysis(await fetchAnalysis());
  }

  // The reply to `api/analysis`, numbered: `{ number, raw, analysis }`, `raw` its text, or null
  // when it failed, `analysis` then the problem as `view.analysis` holds it.
  async function fetchAnalysis() {
    return readAnalysis(fetch("api/analysis"));
  }

  // The reply `asked` (a fetch whose body is the analysis, as `GET api/analysis` gives it),
  // numbered when it was asked for, as `fetchAnalysis` returns it.
  async function readAnalysis(asked) {
    const number = ++analysisAsked;
    const response = await asked;
    if (!response.ok) {
      return {
        number,
        raw: null,
        analysis: { status: "error", data: null, error: await response.text() },
      };
    }

    const raw = await response.text();

    return { number, raw, analysis: null };
  }

  // Takes a reply of `fetchAnalysis`, for the code's stripes and chips even while the map is
  // hidden, and draws it when the map shows.
  async function applyAnalysis(reply) {
    if (reply.number < analysisShown) return;

    analysisShown = reply.number;

    // An unchanged reply keeps the `view.analysis` object, so `drawn.diagram === diagram` stays
    // true and `drawDiagram()` does not build the SVG again.
    if (reply.raw === null || reply.raw !== lastAnalysisRaw) {
      view.analysis = reply.analysis ?? parsedAnalysis(reply.raw);
      lastAnalysisRaw = reply.raw;

      const kept = new Set((view.analysis.data?.diagrams ?? []).map((diagram) => diagram.id));
      for (const id of layouts.keys()) {
        if (!kept.has(id)) layouts.delete(id);
      }

      onChange();
    }

    if (!view.shown) return;
    if (view.analysis.status !== "ready") await loadUncommitted();
    render();
  }

  function parsedAnalysis(raw) {
    const data = JSON.parse(raw);

    return { status: data ? "ready" : "none", data, error: null };
  }

  async function loadUncommitted() {
    const response = await fetch("api/run/uncommitted").catch(() => null);
    view.uncommitted = response?.ok ? await response.json() : null;
  }

  // ---- Choosing the diagram ----------------------------------------------------------------

  // The analysis drawn: a change map's, else the checkout's.
  function shownAnalysis() {
    return view.change ? view.change.analysis : view.analysis.data;
  }

  function diagrams() {
    return shownAnalysis()?.diagrams ?? [];
  }

  // The diagrams the switcher's `kind` shows at the top: those of that kind with no parent.
  function topOf(kind) {
    return diagrams().filter((diagram) => diagram.kind === kind && !diagram.parent);
  }

  // The diagram to draw: the one chosen while it is still there, whose kind the switcher then
  // shows, else the first at the top of the chosen kind, else none: that kind's empty card,
  // which offers to make one.
  // A change map draws Architecture diagrams only (diagram-touched.js, `touched`). While one is
  // still read, or could not be, there is none to choose among, and the diagram chosen stays
  // chosen for when it is: the code's stripes ask for the open diagram meanwhile
  // (`openDiagramId`).
  function current() {
    if (view.change && !view.change.analysis) return null;

    const allowed = (diagram) => !view.change || diagram.kind === "architecture";
    const chosen = diagrams().find((diagram) => diagram.id === view.diagramId && allowed(diagram));
    if (chosen) {
      view.kind = chosen.kind;

      return chosen;
    }

    const shown = topOf(view.kind)[0] ?? null;
    view.diagramId = shown?.id ?? null;

    return shown;
  }

  // The switcher's `kind`, at its first diagram at the top: of the repository's map, which a
  // change map gives way to.
  function showKind(kind) {
    leaveChange();
    view.kind = kind;
    if (kind !== "flow") {
      view.focusFlow = false;
      cancelDictation();
    }

    openDiagram(topOf(kind)[0]?.id ?? null);
  }

  function openDiagram(id) {
    view.diagramId = id;
    view.selected = null;

    // A node `revealNode` asked for is not in the diagram chosen instead.
    view.pendingCentre = null;
    render();
    onChange();
  }

  // ---- Drawing -----------------------------------------------------------------------------

  function render() {
    if (!view.shown) return;

    const ready = (view.change ?? view.analysis).status === "ready";
    const diagram = ready ? current() : null;
    const counts = diagram ? diagramCounts(diagram) : null;
    renderHeader(diagram, counts);
    renderTools(diagram, counts);
    renderFlows();
    renderUnmapped(diagram);
    renderStrip();
    const card = cardInstead(diagram);
    if (card) showCard(card);
    else drawDiagram(diagram);
  }

  // The card shown in place of `diagram`, or null when it can be drawn.
  function cardInstead(diagram) {
    if (view.change) {
      const { status, error } = view.change;
      if (status === "loading") return textCard("Reading the run's changes…");
      if (status === "error") return el("div", "map-card map-error", error);
      if (!diagram) return textCard("The map has no Architecture diagram.");
    } else {
      const { status, error } = view.analysis;
      if (status === "loading") return textCard("Loading…");
      if (status === "error") return errorCard({ error, busy: Boolean(liveRun()), startOver });
      if (!diagram) return view.kind === "flow" ? noFlowCard() : noDiagramCard();
    }

    if (view.dagre === "failed") return dagreCard(ensureDagre);
    if (view.dagre !== "ready") return textCard("Loading the map…");

    return null;
  }

  function renderHeader(diagram, counts) {
    const crumbs = el("div", "crumbs map-crumbs");

    // The way back is the header's first item, outside the crumbs: they clip what overflows
    // them, and a long trail in a narrow map would hide a button among them.
    const back = view.change
      ? [backButton(leaveChangeMap, "Back to the repository's map", "map-change-exit")]
      : [];
    const separator = () => el("span", "map-crumb-sep", "›");
    if (view.change) {
      const { from, to } = view.change;
      const run = from === to ? from : `${from} to ${to}`;
      crumbs.append(el("b", "map-change-label", `Change map · ${run}`));
      if (diagram) crumbs.append(separator());
    } else if (!diagram) crumbs.append(el("b", "", "Map"));

    const trail = diagram ? breadcrumb(shownAnalysis(), diagram) : [];
    const shown = trail.pop();
    for (const step of trail) {
      const up = plainButton("map-crumb", step.title);
      up.addEventListener("click", () => openDiagram(step.id));
      crumbs.append(up, separator());
    }

    if (shown) crumbs.append(el("b", "", shown.title));

    const meta = el("div", "meta map-counts");
    if (diagram) {
      const words = [`${counts.total} node${counts.total === 1 ? "" : "s"}`];
      if (counts.unverified) words.push(`${counts.unverified} unverified`);
      if (counts.outdated) words.push(`${counts.outdated} outdated`);
      if (view.change) {
        const marked = diagram.nodes.filter((node) => view.change.touched.nodes.has(node.id));
        words.push(`${marked.length} touched`);
      }

      meta.textContent = words.join(" · ");
      if (counts.dropped) {
        meta.title = counts.dropped;
        meta.append(el("span", "map-dropped", " · some left out"));
      }
    }

    // Drawn again on every render (a refresh on the window's focus, a check): the button the
    // keyboard was on keeps the focus.
    keepFocus(header, () => header.replaceChildren(...back, crumbs, meta), { byLook: true });
  }

  // Whether the analysis can be added to: there is none yet, or one that reads.
  function usable() {
    return view.analysis.status === "none" || view.analysis.status === "ready";
  }

  const reanalyzeButton = plainButton("button map-tool-btn", "Re-analyze");
  reanalyzeButton.title = "Regenerate the repository map from scratch";
  reanalyzeButton.addEventListener("click", () => startRun("api/analysis", { kind: "analyze" }));

  // What asks for `diagram` again: "update" when some of it is outdated or files are not on it,
  // else "analyze"; or null on a change map, which is not the repository's map, and while the
  // strip offers the Update of a checkout on another history, which is then the one Update.
  function refreshOf(diagram, counts) {
    if (view.change || divergedShown()) return null;

    return counts.outdated > 0 || unmappedOf(diagram) ? "update" : "analyze";
  }

  // Shows or hides `button`, last among the tools.
  function syncRefreshButton(button, shown) {
    if (!shown) {
      button.remove();

      return;
    }

    button.disabled = Boolean(liveRun());
    if (!button.isConnected) tools.append(button);
  }

  // What the one Update or Re-analyze would do now, `{ label, disabled }`, or null for neither.
  function refreshState() {
    const diagram = view.shown && view.analysis.status === "ready" ? current() : null;
    const refresh = diagram && refreshOf(diagram, diagramCounts(diagram));
    if (!refresh) return null;

    const label = refresh === "update" ? "Update the map" : "Draw the map again";

    return { label, disabled: Boolean(liveRun()) };
  }

  function renderTools(diagram, counts) {
    tools.hidden = !view.change && !usable();
    if (tools.hidden) return;

    for (const [kind, button] of kindButtons) {
      // A change map is none of the repository's kinds: each goes back to that map.
      button.setAttribute("aria-pressed", String(!view.change && view.kind === kind));
    }

    const refresh = diagram && refreshOf(diagram, counts);
    syncRefreshButton(updateButton, refresh === "update");
    syncRefreshButton(reanalyzeButton, refresh === "analyze");
    renderTopPicker(diagram);
    searchInput.hidden = !diagram;
    if (diagram && searchInput.value !== view.search) searchInput.value = view.search;
  }

  // The choice among several diagrams at the top of the shown kind, built again only when they
  // change. Analyze deeper of a path no node covers adds an Architecture at the top. The Flows
  // list chooses among flows.
  function renderTopPicker(diagram) {
    const tops = diagram && view.kind !== "flow" ? topOf(view.kind) : [];
    if (tops.length < 2) {
      topPickerEl?.remove();
      topPickerEl = null;
      topPickerKey = null;

      return;
    }

    const top = breadcrumb(shownAnalysis(), diagram)[0].id;
    const key = JSON.stringify([top, tops.map((each) => [each.id, each.title])]);
    if (key === topPickerKey) return;

    topPickerKey = key;
    const picker = topPicker(tops, top);
    if (topPickerEl) topPickerEl.replaceWith(picker);
    else searchInput.before(picker);

    topPickerEl = picker;
  }

  // A choice among the diagrams `tops` at the top of the shown kind, `top` selected.
  function topPicker(tops, top) {
    const picker = el("select", "select map-top");
    picker.setAttribute("aria-label", "Diagram at the top");
    for (const each of tops) {
      const option = el("option", "", each.title);
      option.value = each.id;
      option.selected = each.id === top;
      picker.append(option);
    }

    picker.addEventListener("change", () => openDiagram(picker.value));

    return picker;
  }

  // ---- Deleting and the focus --------------------------------------------------------------

  // Deletes diagram `id`, with the diagrams below its nodes, and draws the analysis left,
  // which the reply holds as a read would.
  async function deleteDiagram(id) {
    const route = `api/analysis?diagram=${encodeURIComponent(id)}`;
    const reply = await readAnalysis(fetch(route, { method: "DELETE" }));
    if (reply.analysis?.status === "error") {
      onError(reply.analysis.error);

      return;
    }

    layouts.delete(id);
    await applyAnalysis(reply);
  }

  // The map takes the focus: the Flows list's box while it is asked for, until it loses the
  // focus, else the selected node, else the diagram.
  function focus() {
    if (view.focusFlow && !flows.hidden) focusFlowInput();
    else focusSelected();
  }

  function focusSelected() {
    (view.drawn?.cards.get(view.selected) ?? body).focus({ preventScroll: true });
  }

  // ---- The cards in place of a diagram -----------------------------------------------------

  function showCard(card) {
    // A glide under way pans the drawn diagram, which this card replaces.
    pan.stopMoving();
    peek.close();
    view.drawn = null;
    nearBar.hidden = true;
    keepFocus(body, () => body.replaceChildren(card), { byLook: true });
  }

  // The empty card of the kind shown.
  function noDiagramCard() {
    const slot = settings()?.analyzer ?? settings()?.agent;

    return emptyCard({
      analyzer: slot ? formatSlot(slot) : "the agent",
      kindName: diagrams().length ? KINDS.find(([kind]) => kind === view.kind)[1] : null,
      uncommitted: view.uncommitted?.uncommitted,
      busy: Boolean(liveRun()),
      analyze: () => startRun("api/analysis", { kind: "analyze" }),
    });
  }

  async function startOver() {
    try {
      const response = await fetch("api/analysis/start-over", { method: "POST" });
      if (response.ok) await load();
      else onError(await response.text());
    } catch (error) {
      onError(String(error));
    }
  }

  // ---- The runs ----------------------------------------------------------------------------

  // Called after every change of the runs: the strip follows the run, and a run that ended
  // well wrote the analysis, which is read again: also with the map closed since, for the code's
  // stripes and chips. Then HEAD is checked again: commits may have landed while it ran.
  function runChanged() {
    syncLive();

    // Adopt an already-live analysis run after a page reload only when no run is tracked yet,
    // so its completion reloads the map and re-enables map action buttons.
    if (!view.runId) {
      const active = liveRun();
      if (active) view.runId = active.id;
    }

    const tracked = view.runId && runs.byId(view.runId);
    if (tracked && !isLive(tracked) && view.settled !== tracked.id) {
      view.settled = tracked.id;
      load()
        .then(() => {
          openMade(tracked);
          return check();
        })
        .catch((error) => onError(String(error)));

      return;
    }

    if (!view.shown) return;

    renderStrip();

    // Trace waits while a run is under way; the box and the rows are kept as they are.
    renderFlows();
  }

  // A deeper analysis or a flow that stored its diagram opens it: it is what was asked for.
  // Analyze and Update change what is drawn already.
  function openMade(run) {
    if (run.analysis?.kind !== "deeper" && run.analysis?.kind !== "flow") return;

    // In the checkout's analysis, which a change map placed earlier does not hold.
    const made = (view.analysis.data?.diagrams ?? []).find((diagram) => diagram.run === run.id);
    if (!made) return;

    leaveChange();
    openDiagram(made.id);
  }

  // ---- The diagram -------------------------------------------------------------------------

  const isWidePane = ({ kind }) =>
    body.clientWidth >= (kind === "flow" ? WIDE_FLOW_PANE : WIDE_PANE);

  // The part of `diagram` near the code pane's file, `{ key, diagram, own }` (`nearPart`), or null
  // where the whole is shown however it is asked for: with the map alone in the window, on a
  // change map, and for a diagram that is read whole beside the code.
  function nearOf(diagram) {
    if (!view.file || view.change || isAlone()) return null;

    const part = nearPart(diagram, view.file);
    if (!part) return null;

    try {
      const whole = layoutDiagram(diagram, window.dagre, layouts, isWidePane(diagram));

      return shownBeside(whole) < READABLE ? part : null;
    } catch {
      // The part is laid out without dagre, which fails on this diagram (`drawDiagram`).
      return part;
    }
  }

  // The part of `diagram` to draw, or null for the whole: asked for, or to search in, or for a
  // node that is not in the part.
  function partOf(diagram) {
    const part = nearOf(diagram);
    if (!part || view.isWhole || view.search || view.wholeFor === view.file) return null;

    if (view.pendingCentre && !part.diagram.nodes.some(({ id }) => id === view.pendingCentre)) {
      view.wholeFor = view.file;

      return null;
    }

    return part;
  }

  // What tells one drawing of `diagram` from another.
  const keyOf = (diagram, part) => part?.key ?? diagram.id;

  // Whether what is drawn is what the pane, and the code beside it, ask for now.
  function isDrawnRight() {
    const { diagram, isWide, key } = view.drawn;

    return isWide === isWidePane(diagram) && key === keyOf(diagram, partOf(diagram));
  }

  // What the bar over the diagram says, as `renderNear` last wrote it.
  let nearShown = null;

  // Says over the diagram that it is only a part, and leads to the whole and back.
  function renderNear(diagram) {
    const part = nearOf(diagram);
    nearBar.hidden = !part;
    const isPart = Boolean(view.drawn.part);
    const shows = part && JSON.stringify([part.key, view.file, isPart]);
    if (!part || shows === nearShown) return;

    nearShown = shows;
    const name = view.file.split("/").at(-1);
    const count = `${part.diagram.nodes.length} of ${diagram.nodes.length} nodes`;
    const says = el("span", "map-near-says", isPart ? `Near ${name} · ${count}` : "The whole map");
    says.title = isPart ? `What ${view.file} holds, and what that is joined to` : "";
    const turn = plainButton("button", isPart ? "Show the whole map" : `Show only near ${name}`);
    turn.addEventListener("click", () => {
      view.isWhole = isPart;
      view.wholeFor = null;
      // A search is what shows the whole: going back ends it.
      if (!isPart) searchInput.value = view.search = "";
      drawDiagram(view.drawn.diagram);
    });
    keepFocus(nearBar, () => nearBar.replaceChildren(says, turn), { byLook: true });
  }

  // Finds `text` among the nodes: of the whole diagram, whatever part of it was drawn.
  function searchFor(text) {
    view.search = text;
    if (view.drawn && !isDrawnRight()) drawDiagram(view.drawn.diagram);
    else syncRings();
  }

  function drawDiagram(diagram) {
    // Skip tearing down and rebuilding the entire SVG when the same diagram and change state
    // are already drawn (e.g. when `render()` runs for a status-strip update or map open).
    const { drawn } = view;
    if (drawn?.diagram === diagram && drawn.change === view.change && isDrawnRight()) {
      syncDrawn();

      return;
    }

    // A glide under way is towards a node of the diagram drawn before: it would pan this one.
    pan.stopMoving();

    const isWide = isWidePane(diagram);
    let part;
    let positioned;
    try {
      part = partOf(diagram);
      positioned = part ? layoutPart(part) : layoutDiagram(diagram, window.dagre, layouts, isWide);
    } catch (error) {
      // dagre has thrown on shapes of graph no test foresaw (diagram-layout.js,
      // `layoutDiagram`): the pane says so, and the rest of the page goes on.
      const card = el("div", "map-card map-error");
      card.append(el("p", "", `The map could not lay out ${diagram.title}: ${error.message}`));

      return showCard(card);
    }

    // Arranged another way than when it was last drawn, for a pane of another width, its cards are
    // elsewhere: it is fitted again.
    const { arrangement } = positioned;
    const key = keyOf(diagram, part);
    if ((arranged.get(key) ?? arrangement) !== arrangement) view.transforms.delete(key);

    arranged.set(key, arrangement);

    if (!positioned.byId.has(view.selected)) view.selected = null;
    dropHover();
    const parts = diagramSvg(diagram, positioned);
    for (const id of part?.own ?? []) parts.cards.get(id).classList.add("own");
    const zoom = pan.zoomControls();
    const legend = mapLegend(positioned, Boolean(view.change));

    // A card that had the focus goes with the old SVG, and the focus with it to the page's
    // body: the selected card takes it back, as an analysis read again redraws under the
    // keyboard.
    const focused = body.contains(document.activeElement);
    body.replaceChildren(parts.svg, ...(legend ? [legend] : []), zoom.bar);
    view.drawn = {
      ...parts,
      diagram,
      part,
      key,
      isWide,
      change: view.change,
      positioned,
      zoomReadout: zoom.readout,
      zoomPercent: null,
    };
    peek.redraw();
    if (focused) focusSelected();
    // The line over the diagram first: it takes of the pane's height.
    renderNear(diagram);
    pan.placeDrawn();
    syncDrawn();
  }

  // Shows on the drawn diagram what may have changed since: the selection, which goes when the
  // diagram is opened again (`openDiagram`), the search, and the code pane's line.
  function syncDrawn() {
    renderNear(view.drawn.diagram);
    view.codeNode = codeNodeNow();
    peek.sync();
    syncSelected();
    syncRings();
    pan.centrePending();
  }

  // The node of the drawn diagram for the code pane's line, or null.
  function codeNodeNow() {
    const { code, drawn } = view;

    return code && nodeAtLine(checkoutDiagram(drawn.diagram), code.path, code.line);
  }

  // `diagram` as SVG, laid out as `positioned`: `{ svg, pane, cards, edgeEls }`, `pane` the group
  // the pan and zoom move, and `cards` the cards by node id.
  function diagramSvg(diagram, positioned) {
    const lit = liveNodes(diagram);
    const parentIds = new Set(diagrams().map((each) => each.parent));

    // The cards, and the boundaries' labels, which select and open a boundary as a card does.
    const cards = new Map();
    const groupsLayer = svgEl("g", "map-groups");
    for (const [index, group] of positioned.groups.entries()) {
      const { box, head } = groupBox(group, {
        index,
        mark: changeMark(group.id),
        selected: group.id === view.selected,
      });
      cards.set(group.id, head);
      groupsLayer.append(box);
    }

    const edgesLayer = svgEl("g", "map-edges");
    const edgeEls = [];
    for (const [index, item] of positioned.edges.entries()) {
      const built = edgeLine(item, positioned.byId, index);
      edgeEls.push(built);
      edgesLayer.append(built.el);
    }

    // A flow's cards are its steps, in order, numbered as the code's gutter numbers them
    // (diagram-marks.js, `fileMarks`).
    const nodesLayer = svgEl("g", "map-nodes");
    const flow = diagram.kind === "flow";
    for (const [index, box] of positioned.nodes.entries()) {
      const card = nodeCard(box, {
        step: flow ? index + 1 : null,
        hasChild: parentIds.has(box.id),
        mark: changeMark(box.id),
        live: lit.has(box.id),
        selected: box.id === view.selected,
      });
      cards.set(box.id, card);
      nodesLayer.append(card);
    }

    const pane = svgEl("g", "map-viewport");
    pane.append(groupsLayer, edgesLayer, nodesLayer);
    const svg = svgEl("svg", "map-canvas", { role: "group", "aria-label": diagram.title });
    svg.append(mapDefs(), pane);

    return { svg, pane, cards, edgeEls };
  }

  // ---- Selection and the keyboard ----------------------------------------------------------

  // Selects node `id`, brings it into view, and focuses its card. With `show`, a click's or
  // Space's, its code is shown beside the map. A map that has the window to itself keeps it, and
  // moves no further than it must: a card over it says what the node is and leads to its code,
  // and follows the selection until it is closed. With `centre`, for a node asked for by name or
  // from the code, it is put in the middle there too. The part of a map near a file is small enough
  // to stay where it is as well.
  function select(id, { show, centre = false }) {
    if (!view.drawn) return;

    view.selected = id;
    syncSelected();
    const box = view.drawn.positioned.byId.get(id);
    const alone = isAlone();
    if (!alone) peek.close();
    else if (show || peek.isOpen()) peek.show(id);

    // The focus first: one that lands on a card out of view centres it, without regard to what
    // covers the diagram.
    view.drawn.cards.get(id)?.focus({ preventScroll: true });
    if (view.drawn.part) pan.glideInto(box, 0);
    else if (alone && !centre) pan.glideInto(box, peek.room());
    else pan.glideToBox(box);

    if (show && !alone) showCode(box);
  }

  // Shows the code of the laid out node `box`, or its dialog when none of its code was found. On a
  // change map, a touched node shows the run's changes at its first hunk instead.
  function showCode(box) {
    if (view.change?.touched.nodes.has(box.id)) {
      const { from, to } = view.change;
      showChangesAt(from, to, (file, hunk) => nodeTouchesHunk(box.node, file, hunk));

      return;
    }

    const node = checkoutNode(box.node);
    const anchor = firstFound(node);
    if (anchor) showAnchor(anchor);
    else openNode(node);
  }

  // The card under `event`, a boundary's label too, or null; and the laid out node of a card.
  const cardAt = (event) => event.target.closest?.("[data-node-id]");
  const boxOf = (card) => view.drawn?.positioned.byId.get(card.dataset.nodeId);

  // The card hit by a single click, with its pointer position: click 1 starts a glide to centre
  // it, which can move it wholly or partly (onto another child element) under the pointer before
  // click 2 of a double click lands, causing WebKit to drop `dblclick`.
  let lastCardClick = null;
  // Whether the press that ends in this click moved the diagram.
  let dragged = false;
  body.addEventListener("pointerdown", () => {
    dragged = false;
  });
  // The second click of a double click may land on the card the first one opened over the pointer:
  // it is still the node's, and presses nothing there.
  body.addEventListener(
    "click",
    (event) => {
      if (event.detail !== 2 || !lastCardClick || !event.target.closest(".map-peek")) return;

      event.stopPropagation();
      const box = view.drawn?.positioned.byId.get(lastCardClick.id);
      lastCardClick = null;
      if (box && !dialogEl.open) openNode(box.node);
    },
    { capture: true },
  );
  body.addEventListener("click", (event) => {
    const last = lastCardClick;
    lastCardClick = null;
    if (
      event.detail === 2 &&
      last &&
      view.drawn?.diagram.id === last.diagram &&
      Math.hypot(event.clientX - last.x, event.clientY - last.y) <= 4
    ) {
      const box = view.drawn.positioned.byId.get(last.id);
      if (box && !dialogEl.open) openNode(box.node);

      return;
    }

    const id = cardAt(event)?.dataset.nodeId;
    if (id === undefined) {
      // By the way the click came: the card's button that was clicked may be gone by now.
      const isOver = event.composedPath().some((each) => each.matches?.(".map-peek, .map-zoom"));
      if (!dragged && !isOver) peek.close();

      return;
    }

    if (view.drawn && event.detail === 1) {
      lastCardClick = { id, x: event.clientX, y: event.clientY, diagram: view.drawn.diagram.id };
    }

    select(id, { show: true });
  });

  // Selects node `nodeId` of diagram `diagramId`, a click on its stripe or chip in the code: at
  // once when that diagram is drawn, else once it is, opened if need be.
  function revealNode(diagramId, nodeId) {
    // A stripe or chip of the code is the checkout's: shown on the repository's map.
    const left = leaveChange();
    const { drawn } = view;
    if (!left && drawn?.diagram.id === diagramId && isDrawnRight() && drawn.cards.has(nodeId)) {
      select(nodeId, { show: false, centre: true });

      return;
    }

    const switched = view.diagramId !== diagramId;
    view.diagramId = diagramId;
    view.selected = nodeId;
    view.pendingCentre = nodeId;
    render();
    if (switched) onChange();
  }

  let codeSynced = null;

  // Follows the code pane's line `line` (1-based) of the file at `path`, or nothing with null:
  // rings the drawn diagram's node for it, and pans to that node when it is wholly off screen. The
  // part of the diagram near the file is drawn when it is another file's (`partOf`).
  // It never opens another diagram, and never pans while the pane is dragged.
  function followCode(path, line) {
    const nextCode = path && line ? { path, line } : null;
    if (
      view.code?.path === nextCode?.path &&
      view.code?.line === nextCode?.line &&
      codeSynced === view.drawn
    ) {
      return;
    }

    view.code = nextCode;
    const isOther = path !== null && path !== view.file;
    if (isOther) Object.assign(view, { file: path, wholeFor: null });
    if (!view.shown || !view.drawn) return;

    const before = view.codeNode;
    if (isOther) drawDiagram(view.drawn.diagram);

    codeSynced = view.drawn;
    const next = codeNodeNow();
    if (next === before) return;

    view.codeNode = next;
    syncRings();
    if (next === null || pan.isPanning() || !pan.hasSize()) return;

    // The checkout's node may be one a change map does not draw.
    const box = view.drawn.positioned.byId.get(next);
    if (box) pan.glideIfOff(box);
  }

  // A card reached with Tab is brought into view: the map clips what is outside it.
  body.addEventListener("focusin", (event) => {
    const card = cardAt(event);
    const box = card && boxOf(card);
    if (box && !pan.isPanning() && pan.hasSize()) pan.glideIfOff(box);
  });
  body.addEventListener("dblclick", (event) => {
    const card = cardAt(event);
    if (!card || dialogEl.open) return;

    lastCardClick = null;
    openNode(boxOf(card).node);
  });

  // Right-click on a node: it is selected, and the menu offers what its dialog does to make
  // more of the map.
  body.addEventListener("contextmenu", (event) => {
    const card = cardAt(event);
    if (!card || !view.drawn) return;

    event.preventDefault();
    const { node } = boxOf(card);
    select(node.id, { show: false });

    // The context-menu key gives no pointer position: the menu opens at the card.
    const box = card.getBoundingClientRect();
    menu.open(event.clientX || box.left + 24, event.clientY || box.bottom, [
      { icon: uiIcon("eye"), label: "Details", key: "↵", run: () => openNode(node) },
      {
        icon: uiIcon("layers"),
        label: "Analyze Deeper",
        detail: node.label,
        disabled: Boolean(liveRun()),
        run: () => analyzeDeeper(node.id),
      },
      {
        icon: uiIcon("route"),
        label: "Trace from Here",
        detail: node.label,
        run: () => traceFrom({ of: node.id, label: node.label }),
      },
    ]);
  });

  mapEl.addEventListener("keydown", (event) => {
    if (event.target.matches("input, select") || event.metaKey || event.ctrlKey) return;

    if (event.key === "/") {
      event.preventDefault();
      if (!searchInput.hidden) searchInput.focus();

      return;
    }

    if (!view.drawn) return;

    if (event.key === "Escape" && peek.isOpen() && isAlone()) {
      // The card over the map goes first, before what the page would close.
      event.stopPropagation();
      peek.close();
      focusSelected();

      return;
    }

    if (event.key === "0") {
      event.preventDefault();
      pan.glideToFit();

      return;
    }

    const card = cardAt(event);
    if (!card) {
      // From the pane itself, an arrow goes to the selected card, else the first.
      if (event.target === body && event.key.startsWith("Arrow")) {
        event.preventDefault();
        const first = tabStop();
        if (first !== undefined) select(first, { show: false });
      }

      return;
    }

    const id = card.dataset.nodeId;
    if (event.key === " ") {
      event.preventDefault();
      select(id, { show: true });
    } else if (event.key === "Enter") {
      // Into the node's deeper diagram, else its dialog, which offers Analyze deeper.
      event.preventDefault();
      const child = childDiagram(shownAnalysis(), id);
      if (child) openDiagram(child.id);
      else openNode(boxOf(card).node);
    } else if (event.key.startsWith("Arrow")) {
      event.preventDefault();
      const next = arrowTarget(view.drawn.positioned, id, event.key);
      if (next) select(next, { show: false });
    }
  });

  return {
    // Shows or hides the map. The first show loads the layout library; every show reads the
    // analysis again.
    setShown(shown) {
      if (view.shown === shown) return;

      view.shown = shown;
      onChange();
      if (!shown) {
        cancelDictation();

        return;
      }

      render();
      ensureDagre();
      load()
        .then(() => check())
        .catch((error) => onError(String(error)));
    },
    runChanged,
    // Reads the analysis again, as at start and on the window's focus: another window may have
    // analyzed, or the code under a node moved. `fetchAnalysis` and `applyAnalysis` are its two
    // halves, for a caller that draws the reply with others.
    load,
    fetchAnalysis,
    applyAnalysis,
    // Compares the analysis with HEAD, which may start the forced update (`check`).
    check,
    // The analysis read last, or null when there is none or it cannot be used.
    analysis: () => view.analysis.data,
    isShown: () => view.shown,
    // The id of the diagram the map shows, or null while it is hidden.
    openDiagramId: () => (view.shown ? (current()?.id ?? null) : null),
    // Labels of the nodes in the currently open diagram, for dictation contextualStrings.
    nodeLabels: () => (view.shown ? (current()?.nodes?.map((node) => node.label) ?? []) : []),
    // Label of the currently selected map node, or null when the map is hidden or none selected.
    selectedNodeLabel: () => {
      if (!view.shown || !view.selected) return null;
      return current()?.nodes?.find((node) => node.id === view.selected)?.label ?? null;
    },
    revealNode,
    followCode,
    focus,
    // The box that finds a node (Cmd-F with the map alone in the window).
    openFind() {
      searchInput.focus();
      searchInput.select();
    },
    // Analyze deeper on a node id or a path, Trace from here at `{ of, label }`, as the file
    // list and the code's menus ask; and whether an analysis of this window is under way, when
    // Analyze Deeper waits.
    analyzeDeeper,
    traceFrom,
    // The dock's tools of the map (code-dock.js).
    canTrace: () => view.shown && usable(),
    fit: pan.glideToFit,
    refreshState,
    refresh: () => (updateButton.isConnected ? updateButton : reanalyzeButton).click(),
    isAnalyzing: () => Boolean(liveRun()),
    hasDraft,
    holdDraft,
    // The run dialog's Change map (run-dialog.js): whether it is offered, and what it shows.
    changeMapState,
    showChangeMap,
    // Whether the map shows a change map, which Escape leaves, and leaving it.
    showsChangeMap: () => view.shown && Boolean(view.change),
    leaveChangeMap,
  };
}
