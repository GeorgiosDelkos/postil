// The map: the analysis's diagrams (`GET api/analysis`, src/analysis.rs) drawn as SVG in the
// pane left of the code, with pan, zoom, search, the keyboard, and the dialog a node opens
// (docs/review-assist.md, "What the engineer sees"). ui/diagram.js has the rules.
//
// The layout library, dagre (ui/vendor/dagre.LICENSE), is loaded by one script element the first
// time the map opens or a Markdown flowchart is drawn (mermaid.js, `loadDagre`), so a window that
// does neither never loads it. Every label, summary and detail is an agent's text: it is set
// as text, and the detail through the Markdown subset (markdown-view.js, `fillMarkdown`), never
// as HTML.

import { dagreCard, emptyCard, errorCard, noFlowCard } from "./diagram-cards.js";
import { diagramChange } from "./diagram-change.js";
import { diagramFlows } from "./diagram-flows.js";
import { diagramHighlight } from "./diagram-highlight.js";
import { nodeDialog } from "./diagram-node-dialog.js";
import { edgeLine, groupBox, mapLegend, nodeCard } from "./diagram-nodes.js";
import { diagramPan } from "./diagram-pan.js";
import { diagramRun } from "./diagram-run.js";
import { arrowMarkers, svgEl } from "./diagram-svg.js";
import { diagramUnmapped } from "./diagram-unmapped.js";
import { layoutDiagram } from "./diagram-layout.js";
import { nodeAtLine } from "./diagram-marks.js";
import { nodeTouchesHunk } from "./diagram-touched.js";
import {
  arrowTarget,
  breadcrumb,
  centreOn,
  childDiagram,
  diagramCounts,
  firstFound,
  fitTransform,
  searchNodes,
} from "./diagram.js";
import { backButton, el, isComposing, keepFocus, plainButton } from "./dom.js";
import { loadDagre } from "./mermaid.js";
import { isLive } from "./run.js";
import { formatSlot } from "./settings.js";
import { uiIcon } from "./ui-icons.js";

const SVG = "http://www.w3.org/2000/svg";

// The kinds a diagram is, as the switcher names them.
const KINDS = [
  ["architecture", "Architecture"],
  ["user_flow", "User Flow"],
  ["flow", "Traces"],
];

// `mapEl` is the map's pane and `dialogEl` the node's `<dialog>`. `runs` is the run panel
// (run-panel.js), which follows the analysis runs, and `menu` the context menu
// (context-menu.js), which a right-click on a node opens. The callbacks:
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
    // Pan and zoom per diagram id, for the session.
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
    // diff touches there (diagram.js, `touched`). `analysis` above stays the checkout's, which
    // the code's stripes and chips show, and which the code pane's lines are compared with.
    change: null,
    // The drawn diagram: its layout, the SVG's viewport group, and the node elements by id.
    drawn: null,
    // A node to centre once its diagram is drawn: `revealNode` asked for it while the layout
    // library or the analysis was still loading.
    pendingCentre: null,
    // The kind and diagram open when the change map was entered, `{ kind, diagramId }`,
    // restored on leaving it.
    beforeChange: null,
  };

  // Every read of the analysis is numbered as it is asked for, and one older than a reply
  // already applied is dropped, as the notes are (app.js, `fetchNotes`).
  let analysisAsked = 0;
  let analysisShown = 0;
  let lastAnalysisRaw = null;

  // Layouts by diagram id and run, for the session (diagram.js, `layoutDiagram`).
  const layouts = new Map();

  let loading = null;

  const header = el("header", "pane-header map-header");
  const tools = el("div", "map-tools");
  const flows = el("section", "map-flows");
  const unmapped = el("details", "map-unmapped");
  const strip = el("div", "map-run");
  const body = el("div", "map-body");
  body.tabIndex = -1;
  mapEl.replaceChildren(header, tools, flows, unmapped, strip, body);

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
    view.search = searchInput.value;
    syncRings();
  });
  searchInput.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Enter") {
      event.preventDefault();
      const diagram = view.drawn?.diagram ?? current();
      if (!diagram) return;

      const [first] = searchNodes(diagram, view.search);
      if (first) select(first, { show: false });
    } else if (event.key === "Escape" && searchInput.value) {
      // Clears the search. An empty search lets Escape reach the page, which closes what is
      // open over the code but, from a text box, never stops the run (run.js, `escapeAction`).
      event.stopPropagation();
      searchInput.value = "";
      view.search = "";
      syncRings();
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

  const {
    viewport,
    transform,
    applyTransform,
    measure,
    dropScheduled,
    stopGlide,
    glideTo,
    glideIfOff,
    centrePending,
    zoomControls,
    isPanning,
  } = diagramPan({
    view,
    body,
    onDrag: () => {
      lastCardClick = null;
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
  } = diagramChange({ view, stopGlide, ensureDagre, render, onChange });
  const { liveNodes, syncLive, syncRings, syncFocus, syncTabStop, dropHover } = diagramHighlight({
    view,
    body,
    runs,
    current,
    isPanning,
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

  // The reply to `api/analysis`, numbered: `{ number, analysis }`, `analysis` as `view.analysis`
  // holds it.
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

    // Reuse the existing `view.analysis` object reference when the payload is unchanged so
    // `drawn.diagram === diagram` stays true and `drawDiagram()` avoids rebuilding the SVG.
    if (reply.raw !== null && reply.raw === lastAnalysisRaw) {
      if (!view.shown) return;
      if (view.analysis.status !== "ready") await loadUncommitted();
      render();

      return;
    }

    if (reply.analysis) {
      lastAnalysisRaw = null;
      view.analysis = reply.analysis;
    } else {
      const data = JSON.parse(reply.raw);
      lastAnalysisRaw = reply.raw;
      view.analysis = { status: data ? "ready" : "none", data, error: null };
    }

    const keptIds = new Set((view.analysis.data?.diagrams ?? []).map((diagram) => diagram.id));
    for (const key of layouts.keys()) {
      if (!keptIds.has(key)) layouts.delete(key);
    }

    onChange();
    if (!view.shown) return;
    if (view.analysis.status !== "ready") await loadUncommitted();
    render();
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
  // A change map draws Architecture diagrams only (diagram.js, `touched`). While one is still
  // read, or could not be, there is none to choose among, and the diagram chosen stays chosen
  // for when it is: the code's stripes ask for the open diagram meanwhile (`openDiagramId`).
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
    if (view.change) {
      const { status, error } = view.change;
      if (status === "loading")
        return showCard(el("div", "map-card", "Reading the run's changes…"));
      if (status === "error") return showCard(el("div", "map-card map-error", error));
      if (!diagram) return showCard(el("div", "map-card", "The map has no Architecture diagram."));
    } else if (view.analysis.status === "loading") {
      return showCard(el("div", "map-card", "Loading…"));
    } else if (view.analysis.status === "error")
      return showCard(
        errorCard({
          error: view.analysis.error,
          busy: Boolean(liveRun()),
          startOver: () => startOver().catch((error) => onError(String(error))),
        }),
      );
    else if (!diagram) return showCard(view.kind === "flow" ? noFlowCard() : noDiagramCard());

    if (view.dagre === "failed") return showCard(dagreCard(() => ensureDagre()));
    if (view.dagre !== "ready") return showCard(el("div", "map-card", "Loading the map…"));

    drawDiagram(diagram);
  }

  function renderHeader(diagram, counts) {
    const crumbs = el("div", "crumbs map-crumbs");

    // The way back is the header's first item, outside the crumbs: they clip what overflows
    // them, and a long trail in a narrow map would hide a button among them.
    const first = [];
    if (view.change) {
      const { from, to } = view.change;
      const run = from === to ? from : `${from} to ${to}`;
      const back = backButton(leaveChangeMap, "Back to the repository's map", "map-change-exit");
      first.push(back);
      crumbs.append(el("b", "map-change-label", `Change map · ${run}`));
      if (diagram) crumbs.append(el("span", "map-crumb-sep", "›"));
    }

    if (diagram) {
      const trail = breadcrumb(shownAnalysis(), diagram);
      trail.forEach((step, index) => {
        if (index > 0) crumbs.append(el("span", "map-crumb-sep", "›"));
        if (index === trail.length - 1) crumbs.append(el("b", "", step.title));
        else {
          const up = plainButton("map-crumb", step.title);
          up.addEventListener("click", () => openDiagram(step.id));
          crumbs.append(up);
        }
      });
    } else if (!view.change) crumbs.append(el("b", "", "Map"));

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
    keepFocus(header, () => header.replaceChildren(...first, crumbs, meta), { byLook: true });
  }

  // Whether the analysis can be added to: there is none yet, or one that reads.
  function usable() {
    return view.analysis.status === "none" || view.analysis.status === "ready";
  }

  const reanalyzeButton = plainButton("button map-tool-btn", "Re-analyze");
  reanalyzeButton.title = "Regenerate the repository map from scratch";
  reanalyzeButton.addEventListener("click", () => startRun("api/analysis", { kind: "analyze" }));

  // Update changes the repository's map, which a change map is not. While the strip offers
  // the Update of a checkout on another history, it is the one Update.
  function syncMapRefreshTools(diagram, counts) {
    const stale = counts.outdated > 0 || unmappedOf(diagram);
    const showUpdate = !view.change && stale && !divergedShown();
    const showReanalyze = !view.change && !showUpdate && !divergedShown();
    if (showUpdate) {
      updateButton.disabled = Boolean(liveRun());
      if (!updateButton.isConnected) tools.append(updateButton);
    } else {
      updateButton.remove();
    }

    if (showReanalyze) {
      reanalyzeButton.disabled = Boolean(liveRun());
      if (!reanalyzeButton.isConnected) tools.append(reanalyzeButton);
    } else {
      reanalyzeButton.remove();
    }
  }

  // What the one Update or Re-analyze would do now, `{ label, disabled }`, or null for neither.
  function refreshState() {
    const diagram = view.shown && view.analysis.status === "ready" ? current() : null;
    if (!diagram || view.change || divergedShown()) return null;

    const stale = diagramCounts(diagram).outdated > 0 || unmappedOf(diagram);

    return { label: stale ? "Update the map" : "Draw the map again", disabled: Boolean(liveRun()) };
  }

  function renderTools(diagram, counts) {
    tools.hidden = !view.change && !usable();
    if (tools.hidden) return;

    for (const [kind, button] of kindButtons) {
      // A change map is none of the repository's kinds: each goes back to that map.
      button.setAttribute("aria-pressed", String(!view.change && view.kind === kind));
    }

    if (!diagram) {
      if (topPickerEl) {
        topPickerEl.remove();
        topPickerEl = null;
        topPickerKey = null;
      }

      searchInput.hidden = true;
      updateButton.remove();
      reanalyzeButton.remove();

      return;
    }

    // Analyze deeper of a path no node covers adds an Architecture at the top: there may be
    // several. The Flows list chooses among flows.
    const tops = topOf(view.kind);
    if (view.kind !== "flow" && tops.length > 1) {
      const top = breadcrumb(shownAnalysis(), diagram)[0].id;
      const key = JSON.stringify([top, tops.map((each) => [each.id, each.title])]);
      if (key !== topPickerKey) {
        topPickerKey = key;
        const nextPicker = topPicker(tops, top);
        if (topPickerEl) topPickerEl.replaceWith(nextPicker);
        else searchInput.before(nextPicker);

        topPickerEl = nextPicker;
      }
    } else if (topPickerEl) {
      topPickerEl.remove();
      topPickerEl = null;
      topPickerKey = null;
    }

    searchInput.hidden = false;
    if (searchInput.value !== view.search) searchInput.value = view.search;

    syncMapRefreshTools(diagram, counts);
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
    else (view.drawn?.cards.get(view.selected) ?? body).focus({ preventScroll: true });
  }

  // ---- The cards in place of a diagram -----------------------------------------------------

  function showCard(card) {
    // A glide under way pans the drawn diagram, which this card replaces.
    stopGlide();
    view.drawn = null;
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
    const response = await fetch("api/analysis/start-over", { method: "POST" });
    if (!response.ok) {
      onError(await response.text());
      return;
    }
    await load();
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

  function drawDiagram(diagram) {
    // Skip tearing down and rebuilding the entire SVG when the same diagram and change state
    // are already drawn (e.g. when `render()` runs for a status-strip update or map open).
    if (view.drawn && view.drawn.diagram === diagram && view.drawn.change === view.change) {
      const placed = checkoutDiagram(diagram);
      view.codeNode = view.code && nodeAtLine(placed, view.code.path, view.code.line);
      // The diagram opened again lets its selection go (`openDiagram`): the cards say so.
      for (const [each, card] of view.drawn.cards) {
        card.classList.toggle("selected", each === view.selected);
      }

      syncFocus();
      syncTabStop();
      syncRings();
      centrePending();

      return;
    }

    // A glide under way is towards a node of the diagram drawn before: it would pan this one.
    stopGlide();
    dropScheduled();

    let positioned;
    try {
      positioned = layoutDiagram(diagram, window.dagre, layouts);
    } catch (error) {
      // dagre has thrown on shapes of graph no test foresaw (diagram.js, `layoutDiagram`): the
      // pane says so, and the rest of the page goes on.
      const card = el("div", "map-card map-error");
      card.append(el("p", "", `The map could not lay out ${diagram.title}: ${error.message}`));

      return showCard(card);
    }

    if (positioned.byId.has(view.selected) === false) view.selected = null;
    dropHover();
    const svg = document.createElementNS(SVG, "svg");
    svg.classList.add("map-canvas");
    svg.setAttribute("role", "group");
    svg.setAttribute("aria-label", diagram.title);
    svg.append(arrowMarkers());
    const pane = document.createElementNS(SVG, "g");
    pane.classList.add("map-viewport");

    // Precompute parent node IDs once so `nodeCard` checks deeper-diagram existence in O(1).
    const parentIds = new Set();
    for (const each of shownAnalysis()?.diagrams ?? []) {
      if (each.parent) parentIds.add(each.parent);
    }

    // The cards, and the boundaries' labels, which select and open a boundary as a card does.
    const cards = new Map();
    const groupsLayer = svgEl("g", "map-groups");
    for (const group of positioned.groups) {
      const { box, head } = groupBox(group, {
        mark: changeMark(group.id),
        selected: group.id === view.selected,
      });
      cards.set(group.id, head);
      groupsLayer.append(box);
    }

    const edgesLayer = svgEl("g", "map-edges");
    const edgeEls = [];
    for (const item of positioned.edges) {
      const built = edgeLine(item, positioned.byId);
      edgeEls.push(built);
      edgesLayer.append(built.el);
    }

    // A flow's cards are its steps, in order, numbered as the code's gutter numbers them
    // (diagram.js, `fileMarks`).
    const nodesLayer = svgEl("g", "map-nodes");
    const flow = diagram.kind === "flow";
    for (const [index, box] of positioned.nodes.entries()) {
      const card = nodeCard(box, {
        step: flow ? index + 1 : null,
        hasChild: parentIds.has(box.id),
        mark: changeMark(box.id),
        live: liveNodes().has(box.id),
        selected: box.id === view.selected,
      });
      cards.set(box.id, card);
      nodesLayer.append(card);
    }

    pane.append(groupsLayer, edgesLayer, nodesLayer);
    svg.append(pane);
    const zoom = zoomControls();
    const legend = mapLegend(positioned, Boolean(view.change));

    // A card that had the focus goes with the old SVG, and the focus with it to the page's
    // body: the selected card takes it back, as an analysis read again redraws under the
    // keyboard.
    const focused = body.contains(document.activeElement);
    body.replaceChildren(...(legend ? [svg, legend, zoom.bar] : [svg, zoom.bar]));
    view.drawn = {
      diagram,
      change: view.change,
      positioned,
      svg,
      pane,
      cards,
      edgeEls,
      zoomReadout: zoom.readout,
      lastZoomPct: null,
    };
    if (focused) (cards.get(view.selected) ?? body).focus({ preventScroll: true });
    // Strip or unmapped changes in the same `render()` alter `body`'s height before ResizeObserver
    // fires: measure once here so the initial fit does not jump a frame later.
    measure();

    if (!view.transforms.has(diagram.id) && viewport().width > 0) {
      view.transforms.set(diagram.id, fitTransform(positioned, viewport()));
    }

    applyTransform();
    const placed = checkoutDiagram(diagram);
    view.codeNode = view.code && nodeAtLine(placed, view.code.path, view.code.line);
    syncRings();
    syncFocus();
    syncTabStop();
    centrePending();
  }

  // ---- Selection and the keyboard ----------------------------------------------------------

  // Selects node `id`, glides to it, and focuses its card. With `show`, a click's or Space's,
  // its code is shown, which takes the map's place when the map is alone, or its dialog opens
  // when none of its code was found. On a change map, a touched node shows the run's changes at
  // its first hunk instead.
  function select(id, { show }) {
    if (!view.drawn) return;

    view.selected = id;
    for (const [each, card] of view.drawn.cards) card.classList.toggle("selected", each === id);
    syncFocus();
    syncTabStop();
    const box = view.drawn.positioned.byId.get(id);
    glideTo(centreOn(box, viewport(), transform()));
    view.drawn.cards.get(id)?.focus({ preventScroll: true });
    if (!show) return;

    if (view.change?.touched.nodes.has(id)) {
      const { from, to } = view.change;
      showChangesAt(from, to, (file, hunk) => nodeTouchesHunk(box.node, file, hunk));

      return;
    }

    const node = checkoutNode(box.node);
    const anchor = firstFound(node);
    if (anchor) showAnchor(anchor);
    else openNode(node);
  }

  // The card hit by a single click, with its pointer position: click 1 starts a glide to centre
  // it, which can move it wholly or partly (onto another child element) under the pointer before
  // click 2 of a double click lands, causing WebKit to drop `dblclick`.
  let lastCardClick = null;
  body.addEventListener("click", (event) => {
    const card = event.target.closest("[data-node-id]");
    if (
      event.detail === 2 &&
      lastCardClick &&
      view.drawn?.diagram.id === lastCardClick.diagram &&
      Math.hypot(event.clientX - lastCardClick.x, event.clientY - lastCardClick.y) <= 4
    ) {
      const entry = view.drawn.positioned.byId.get(lastCardClick.id);
      lastCardClick = null;
      if (entry && !dialogEl.open) openNode(entry.node);

      return;
    }
    if (card) {
      const id = card.dataset.nodeId;
      lastCardClick =
        view.drawn && event.detail === 1
          ? { id, x: event.clientX, y: event.clientY, diagram: view.drawn.diagram.id }
          : null;
      select(id, { show: true });
    } else {
      lastCardClick = null;
    }
  });

  // Selects node `nodeId` of diagram `diagramId`, a click on its stripe or chip in the code: at
  // once when that diagram is drawn, else once it is, opened if need be.
  function revealNode(diagramId, nodeId) {
    // A stripe or chip of the code is the checkout's: shown on the repository's map.
    const left = leaveChange();
    if (!left && view.drawn?.diagram.id === diagramId && view.drawn.cards.has(nodeId)) {
      select(nodeId, { show: false });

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
  // rings the drawn diagram's node for it, and pans to that node when it is wholly off screen.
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
    if (!view.shown || !view.drawn) return;

    codeSynced = view.drawn;
    const next = view.code && nodeAtLine(checkoutDiagram(view.drawn.diagram), path, line);
    if (next === view.codeNode) return;

    view.codeNode = next;
    syncRings();
    if (next === null || isPanning() || viewport().width === 0) return;

    // The checkout's node may be one a change map does not draw.
    const box = view.drawn.positioned.byId.get(next);
    if (box) glideIfOff(box);
  }

  // A card reached with Tab is brought into view: the map clips what is outside it.
  body.addEventListener("focusin", (event) => {
    const card = event.target.closest?.("[data-node-id]");
    const box = card && view.drawn?.positioned.byId.get(card.dataset.nodeId);
    if (box && !isPanning() && viewport().width > 0) glideIfOff(box);
  });
  body.addEventListener("dblclick", (event) => {
    if (dialogEl.open) return;
    const card = event.target.closest("[data-node-id]");
    if (card) {
      lastCardClick = null;
      openNode(view.drawn.positioned.byId.get(card.dataset.nodeId).node);
    }
  });

  // Right-click on a node: it is selected, and the menu offers what its dialog does to make
  // more of the map.
  body.addEventListener("contextmenu", (event) => {
    const card = event.target.closest("[data-node-id]");
    if (!card || !view.drawn) return;

    event.preventDefault();
    const { node } = view.drawn.positioned.byId.get(card.dataset.nodeId);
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

    if (event.key === "0") {
      event.preventDefault();
      glideTo(fitTransform(view.drawn.positioned, viewport()));

      return;
    }

    const card = event.target.closest?.("[data-node-id]");
    if (!card) {
      // From the pane itself, an arrow goes to the selected card, else the first.
      if (event.target === body && event.key.startsWith("Arrow")) {
        event.preventDefault();
        const first = view.drawn.cards.has(view.selected)
          ? view.selected
          : view.drawn.cards.keys().next().value;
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
      else openNode(view.drawn.positioned.byId.get(id).node);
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
    fit: () => {
      if (view.drawn) glideTo(fitTransform(view.drawn.positioned, viewport()));
    },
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
