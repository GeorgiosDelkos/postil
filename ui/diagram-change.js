// A run's change map: what it touched on the Architecture, drawn in place of the repository's map.

import { touched } from "./diagram-touched.js";
import { errorText } from "./dom.js";
import { parsePatch } from "./patch.js";

// `view` is the map's state (diagram-view.js), of which this keeps `change` and `beforeChange`,
// and moves `kind`, `diagramId` and `selected` on entering and leaving a change map.
export function diagramChange({ view, stopGlide, ensureDagre, render, onChange }) {
  // Every change map asked for is numbered, and a reply to an older one, or to one left since,
  // is dropped.
  let changeAsked = 0;

  // Whether the map can show what a run touched (run-dialog.js): "none" with no analysis to
  // read, "no-architecture" when it has no Architecture diagram, else "ready".
  function changeMapState() {
    if (view.analysis.status !== "ready") return "none";
    const top = (diagram) => diagram.kind === "architecture" && !diagram.parent;
    return view.analysis.data.diagrams.some(top) ? "ready" : "no-architecture";
  }

  // Draws what runs `from` to `to` changed on the Architecture, placed where its code was
  // before the first of them (docs/review-assist-plan.md, 8.6): touched nodes filled, those
  // one edge away outlined, and the changed files no node covers under "Not on the map".
  async function showChangeMap(from, to) {
    const asked = ++changeAsked;

    // A glide under way pans the diagram this replaces.
    stopGlide();

    // The repository's diagram open before, which leaving the change map goes back to: the
    // change map draws Architecture only, and choosing among them moves `view.diagramId`.
    if (!view.change) view.beforeChange = { kind: view.kind, diagramId: view.diagramId };
    view.change = {
      status: "loading",
      from,
      to,
      error: null,
      analysis: null,
      touched: null,
    };
    view.kind = "architecture";
    view.selected = null;
    ensureDagre();
    render();
    let read;
    try {
      read = await readChange(from, to);
    } catch (error) {
      read = { status: "error", error: errorText(error) };
    }

    if (asked !== changeAsked) return;

    // `render` draws the diagram chosen while it is an Architecture, else the first one.
    view.change = { ...view.change, ...read };
    render();
    onChange();
  }

  // The change map's state once read: `{ status: "ready", analysis, touched }`, or
  // `{ status: "error", error }` with the server's reason.
  async function readChange(from, to) {
    const query = `from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
    const changes = await fetch(`api/run/changes?${query}`);
    if (!changes.ok) return { status: "error", error: await changes.text() };

    const { before, patch } = await changes.json();
    const placed = await fetch(`api/analysis?at=${encodeURIComponent(before)}`);
    if (!placed.ok) return { status: "error", error: await placed.text() };

    const analysis = await placed.json();
    if (!analysis) return { status: "error", error: "There is no analysis to draw the change on." };

    const files = parsePatch(patch);

    return { status: "ready", error: null, analysis, touched: touched(analysis, files) };
  }

  // Leaves the change map for the repository's map, and drops a reply still to come. Returns
  // whether a change map was shown.
  function leaveChange() {
    if (!view.change) return false;

    view.change = null;
    changeAsked += 1;
    if (view.beforeChange) {
      ({ kind: view.kind, diagramId: view.diagramId } = view.beforeChange);
      view.beforeChange = null;
      view.selected = null;
    }

    return true;
  }

  // Escape on a change map (page-keys.js): back to the repository's map.
  function leaveChangeMap() {
    if (!leaveChange()) return;
    render();
    onChange();
  }

  // `diagram` as the checkout's analysis places it, for what compares it with the code pane,
  // which shows the files as they are now (`checkoutNode`): the drawn one when there is no
  // change map, or the checkout's analysis no longer has it.
  function checkoutDiagram(diagram) {
    if (!view.change) return diagram;
    const all = view.analysis.data?.diagrams ?? [];
    return all.find((each) => each.id === diagram.id) ?? diagram;
  }

  // "touched" when the change map's run touched node `id`, "near" when it is one edge from one
  // that is, else null.
  function changeMark(id) {
    const marks = view.change?.touched;
    if (marks?.nodes.has(id)) return "touched";
    if (marks?.near.has(id)) return "near";

    return null;
  }

  // `node` as the checkout's analysis places it: a change map's nodes are placed at the run's
  // fork, and their lines would open the wrong lines of the files as they are now. The node
  // itself when the checkout's analysis no longer has it.
  function checkoutNode(node) {
    if (!view.change) return node;
    const all = (view.analysis.data?.diagrams ?? []).flatMap((diagram) => diagram.nodes);
    return all.find((each) => each.id === node.id) ?? node;
  }

  return {
    changeMapState,
    showChangeMap,
    leaveChange,
    leaveChangeMap,
    checkoutDiagram,
    checkoutNode,
    changeMark,
  };
}
