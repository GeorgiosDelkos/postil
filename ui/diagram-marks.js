// The link between the map and the code (docs/review-assist.md): the stripes and chips of a file,
// and the node a line of it stands in.

import { boundaries, diagramOf } from "./diagram.js";

// Whether code reference `anchor` was placed in the code: found, or outdated at its last lines
// (src/analysis.rs, `place`). An unverified one points at nothing.
const placed = (anchor) => anchor.state === "found" || anchor.state === "outdated";

// The one of `anchors` that 1-based `line` shows: of the placed references to lines that
// cover it, the smallest range; of equal ranges, the deepest under the top level (`depth`,
// 0 when absent); of those, the first. Null when none covers it.
export function innermost(anchors, line) {
  let best = null;
  for (const anchor of anchors) {
    if (anchor.target !== "lines" || !placed(anchor)) continue;

    const { start, end } = anchor.lines;
    if (line < start || end < line) continue;

    const span = end - start;
    const depth = anchor.depth ?? 0;
    if (!best || span < best.span || (span === best.span && depth > best.depth)) {
      best = { anchor, span, depth };
    }
  }
  return best?.anchor ?? null;
}

// The stripes and chips of the file at `path`, `lineCount` lines long, from `analysis` (`GET
// api/analysis`), as a Map from each covered 0-based line to `{ diagramId, nodeId, label,
// outdated, step, chip, key }`:
// - the node is the innermost (`innermost`) of the Architecture kind on that line, else of any
//   kind, and `outdated` says its reference is;
// - `chip`, on the first line a reference of the node shows, unless the line before shows the
//   same node, is `{ diagramId, nodeId, label, others }`, `others` the innermost node on that
//   line of each other diagram, `{ diagramId, diagramTitle, nodeId, label }`, else null;
// - `step` is the step number of a card of the flow `openDiagramId` on the first line of its
//   first reference in the file, else null;
// - `key` changes whenever anything above does, so a row compares it to redraw.
// A reference past the end of a file that shrank draws only up to its end.
export function fileMarks(analysis, path, lineCount, { openDiagramId = null } = {}) {
  const marks = new Map();
  if (!analysis || !path || lineCount === 0) return marks;

  // Precompute diagram depths once (O(D)) instead of rebuilding the diagram map per diagram.
  const diagramById = new Map(analysis.diagrams.map((d) => [d.id, d]));
  const depthOf = (diagram) => {
    let depth = 0;
    const seen = new Set();
    for (
      let at = diagram;
      at && !seen.has(at.id);
      at = at.parent ? diagramById.get(diagramOf(at.parent)) : null
    ) {
      seen.add(at.id);
      depth += 1;
    }

    return depth - 1;
  };

  // Collect intervals instead of expanding every anchor into per-line arrays. Between consecutive
  // critical points (anchor starts/ends and flow step lines), the covering anchors and winner are
  // identical, so we compute `innermost` once per segment and share the continuation mark object.
  const intervals = [];
  const steps = new Map();
  const points = new Set();
  for (const diagram of analysis.diagrams) {
    const depth = depthOf(diagram);
    const open = diagram.id === openDiagramId && diagram.kind === "flow";
    const parents = boundaries(diagram);
    let step = 0;
    for (const node of diagram.nodes) {
      if (open && !parents.has(node.id)) step += 1;
      let first = true;
      for (const anchor of node.anchors) {
        if (anchor.path !== path || anchor.target !== "lines" || !placed(anchor)) continue;
        // Past the end of a file that shrank: nothing to draw, and no step to number.
        if (anchor.lines.start > lineCount) continue;

        if (open && first && !parents.has(node.id)) {
          steps.set(anchor.lines.start - 1, step);
          points.add(anchor.lines.start);
          points.add(anchor.lines.start + 1);
        }

        first = false;
        const start = anchor.lines.start;
        const end = Math.min(anchor.lines.end, lineCount);
        intervals.push({ start, end, cited: { ...anchor, depth, diagram, node } });
        points.add(start);
        points.add(end + 1);
      }
    }
  }

  if (intervals.length === 0) return marks;

  // The references that won a line already: each is chipped the first time it wins one, which
  // for an outer node whose first lines an inner one wins is below them.
  const shown = new Set();
  const sortedPoints = [...points].sort((a, b) => a - b);
  for (let p = 0; p < sortedPoints.length - 1; p += 1) {
    const segStart = sortedPoints[p];
    const segEnd = Math.min(sortedPoints[p + 1], lineCount + 1);
    if (segStart > lineCount || segStart >= segEnd) continue;

    const cited = [];
    const architecture = [];
    for (const iv of intervals) {
      if (iv.start <= segStart && iv.end >= segStart) {
        cited.push(iv.cited);
        if (iv.cited.diagram.kind === "architecture") architecture.push(iv.cited);
      }
    }

    if (cited.length === 0) continue;

    const winner = innermost(architecture, segStart) ?? innermost(cited, segStart);
    const before = marks.get(segStart - 2);
    // A node's second reference right after its first continues its stripe, unchipped.
    const opens = !shown.has(winner) && before?.nodeId !== winner.node.id;
    shown.add(winner);
    const chip = opens ? chipOf(winner, cited, segStart) : null;
    const step = steps.get(segStart - 1) ?? null;
    const outdated = winner.state === "outdated";

    // A chip with no other diagram behind it is told from no chip: a row that keeps its node
    // but gains or loses the chip (an inner node now wins the lines above) is drawn again.
    const others = chip ? `+${chip.others.map((other) => other.nodeId).join(",")}` : "";
    const firstMark = {
      diagramId: winner.diagram.id,
      nodeId: winner.node.id,
      label: winner.node.label,
      outdated,
      step,
      chip,
      key: `${winner.node.id}\0${winner.node.label}\0${outdated ? 1 : 0}\0${step ?? ""}\0${others}`,
    };
    marks.set(segStart - 1, firstMark);

    if (segStart + 1 < segEnd) {
      const contMark =
        chip === null && step === null
          ? firstMark
          : {
              diagramId: winner.diagram.id,
              nodeId: winner.node.id,
              label: winner.node.label,
              outdated,
              step: null,
              chip: null,
              key: `${winner.node.id}\0${winner.node.label}\0${outdated ? 1 : 0}\0\0`,
            };
      for (let line = segStart + 1; line < segEnd; line += 1) {
        marks.set(line - 1, contMark);
      }
    }
  }

  return marks;
}

// The chip of `winner` on `line`: its node, and the innermost node of each other diagram among
// the references `cited` there, in the file's order of diagrams.
function chipOf(winner, cited, line) {
  const others = [];
  const seen = new Set([winner.diagram.id]);
  for (const { diagram } of cited) {
    if (seen.has(diagram.id)) continue;

    seen.add(diagram.id);
    const inner = innermost(
      cited.filter((each) => each.diagram === diagram),
      line,
    );
    others.push({
      diagramId: diagram.id,
      diagramTitle: diagram.title,
      nodeId: inner.node.id,
      label: inner.node.label,
    });
  }

  return { diagramId: winner.diagram.id, nodeId: winner.node.id, label: winner.node.label, others };
}

// Cached per-diagram index of anchors by path, avoiding full-diagram allocations on every scroll
// frame.
const anchorsByPathCache = new WeakMap();

function anchorsForPath(diagram, path) {
  let byPath = anchorsByPathCache.get(diagram);
  if (!byPath) {
    byPath = new Map();
    for (const node of diagram.nodes) {
      for (const anchor of node.anchors) {
        let list = byPath.get(anchor.path);
        if (!list) {
          list = [];
          byPath.set(anchor.path, list);
        }
        list.push({ ...anchor, node });
      }
    }
    anchorsByPathCache.set(diagram, byPath);
  }
  return byPath.get(path) ?? [];
}

// The id of the node of `diagram` that 1-based `line` of the file at `path` stands in: the one
// whose referenced lines are innermost there, else the first that references the whole file,
// else null. A folder's node rings nothing: every line of every file in it would ring it.
export function nodeAtLine(diagram, path, line) {
  const cited = anchorsForPath(diagram, path);
  if (cited.length === 0) return null;

  const inner = innermost(cited, line);
  if (inner) return inner.node.id;

  const whole = cited.find((anchor) => anchor.target === "file" && placed(anchor));

  return whole?.node.id ?? null;
}
