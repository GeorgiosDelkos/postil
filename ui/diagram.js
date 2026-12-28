// The map's rules, kept apart from the document so `node --test` runs them: a node's state from
// its code references, search, the breadcrumb, and the pan and zoom arithmetic of a diagram of
// `GET api/analysis` (src/analysis.rs). Its layout is in diagram-layout.js, what the code shows
// of it in diagram-marks.js, and the change map's rules in diagram-touched.js.
//
// A diagram is `{ id, kind, title, parent, run, nodes, edges, dropped }`; a node `{ id, kind,
// label, summary, detail, group, anchors }`; an edge `{ from, to, label, anchor }`; a code
// reference `{ path, target, lines, snippet, state, reason }`, `state` "found", "outdated" or
// "unverified".

// How far the map zooms out and in: 25% shows a 200-node diagram whole in a 1440 px window;
// past 200% a card's text is larger than anything else on the page.
export const ZOOM_MIN = 0.25;
export const ZOOM_MAX = 2;

/**
 * The first `n` UTF-16 units of `text`, one fewer when the cut would split a surrogate pair
 * (an emoji, say), which would draw as U+FFFD.
 * @param {string} text
 * @param {number} n
 * @returns {string}
 */
export function cutAt(text, n) {
  const end = Math.max(0, n);
  const last = text.charCodeAt(end - 1);
  return text.slice(0, last >= 0xd800 && last <= 0xdbff && end < text.length ? end - 1 : end);
}

// Characters about as wide as they are tall: CJK, Hangul, full-width forms, emoji and flags.
const WIDE =
  /[MW@\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\uff00-\uff60\u{20000}-\u{3ffff}\p{Extended_Pictographic}\p{Regional_Indicator}]/u;

// How much of a line `char` takes in the page's font, in lowercase letters, as measured there.
function charRoom(char) {
  if (WIDE.test(char)) return 2;
  if (!/\p{Lu}/u.test(char)) return 1;

  return char <= "Z" ? 1.1 : 1.3;
}

// The room `text` takes on one line, in lowercase letters.
export const roomOf = (text) => [...text].reduce((sum, char) => sum + charRoom(char), 0);

// `text` cut to `room` lowercase letters' width, with "…" when it does not fit: one of capitals
// or wide characters is cut sooner, so that it stays in its box. The capitals of a few words
// ("User Settings Store") are within the slack a box has.
export function fitLabel(text, room) {
  const most = room + 0.5;
  if (roomOf(text) <= most) return text;

  let taken = 0;
  let kept = "";
  for (const char of text) {
    taken += charRoom(char);
    if (taken > most - 1) break;

    kept += char;
  }

  return `${kept}…`;
}

// The height of an edge label's pill, in CSS px at zoom 1.
export const LABEL_HEIGHT = 20;

// An edge's label as its pill shows it, and the pill's width: the layout keeps room for what is
// drawn.
export function edgeLabel(label) {
  const text = fitLabel(label.trim(), 26);

  return { text, width: Math.max(28, roomOf(text) * 6 + 16) };
}

// The curve an edge across boundaries takes from `a` to `b`, as a Bézier's four points: it leaves
// and enters along `axis` ("x" or "y"), the side of the boxes it joins, so it bends between them
// and not over them.
export function curveOf([a, b], axis) {
  const along = b[axis] - a[axis];
  const bend = Math.sign(along) * Math.min(Math.abs(along) * 0.5, 130);
  const moved = (point, by) => ({ ...point, [axis]: point[axis] + by });

  return [a, moved(a, bend), moved(b, -bend), b];
}

// The point at `t`, 0 to 1, of the curve `curveOf` gives.
export function curveAt([a, c, d, b], t) {
  const u = 1 - t;
  const at = (key) =>
    u ** 3 * a[key] + 3 * u ** 2 * t * c[key] + 3 * u * t ** 2 * d[key] + t ** 3 * b[key];

  return { x: at("x"), y: at("y") };
}

// Wraps `text` onto at most `maxLines` lines of at most `maxChars` characters, breaking on
// spaces when possible and ellipsising the final line when text overflows, and a word cut to
// fit a line.
export function wrapLines(text, maxChars, maxLines = 2) {
  const clean = String(text ?? "")
    .trim()
    .replace(/\s+/g, " ");
  if (!clean) return [];

  const words = clean.split(" ");
  const lines = [];
  let line = "";
  for (let i = 0; i < words.length; i += 1) {
    const word = words[i];
    const next = line ? `${line} ${word}` : word;
    if (next.length <= maxChars) {
      line = next;
      continue;
    }

    if (lines.length === maxLines - 1) {
      const rest = line ? `${line} ${words.slice(i).join(" ")}` : words.slice(i).join(" ");
      lines.push(rest.length > maxChars ? `${cutAt(rest, maxChars - 1).trimEnd()}…` : rest);

      return lines;
    }

    if (line) {
      lines.push(line);
      // A word longer than a line is cut, and says so, wherever it falls.
      line = word.length > maxChars ? `${cutAt(word, maxChars - 1)}…` : word;
    } else {
      lines.push(`${cutAt(word, maxChars - 1)}…`);
      line = "";
    }
  }

  if (line) lines.push(line);

  return lines;
}

// The ids of the boundaries with children: drawn around them, not as cards.
export function boundaries(diagram) {
  return new Set(diagram.nodes.map((node) => node.group).filter(Boolean));
}

// Adds `value` to the list `map` holds for `key`.
export function addTo(map, key, value) {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

// Whether the code a node stands for was found: "unverified" when none of its references
// ever matched the code (docs/review-assist.md, "Code references"), "outdated" when one that
// matched no longer does, else "found".
export function nodeState(node) {
  const states = node.anchors.map((anchor) => anchor.state);
  if (!states.some((state) => state !== "unverified")) return "unverified";
  return states.includes("outdated") ? "outdated" : "found";
}

// The first reference of `node` whose code is where it says, the one a click shows; null when
// it has none.
export function firstFound(node) {
  return node.anchors.find((anchor) => anchor.state === "found") ?? null;
}

// The longest question a flow takes, in characters (src/analysis/prompt.rs, `MAX_QUESTION`),
// and the most files not on the map an update sends (`MAX_NEW_FILES` there).
const MAX_FLOW_QUESTION = 300;
export const MAX_UPDATE_FILES = 200;

// Why `text` is no flow's question, in words, or null when it is one: 1 to 300 characters once
// trimmed, counted as the route counts them (`chars`, Unicode scalar values), so an emoji is one
// character where `length` would count two.
export function checkFlowQuestion(text) {
  const length = [...text.trim()].length;
  if (length === 0) return "Ask a question: how does something happen?";

  if (length > MAX_FLOW_QUESTION) {
    return `A trace's question is at most ${MAX_FLOW_QUESTION} characters, not ${length}.`;
  }

  return null;
}

// What the map's header says of `diagram`: its node count, how many are unverified and
// outdated, and what its runs left out, in words, or null when nothing was.
export function diagramCounts(diagram) {
  const cards = diagram.nodes.map(nodeState);
  return {
    total: cards.length,
    unverified: cards.filter((state) => state === "unverified").length,
    outdated: cards.filter((state) => state === "outdated").length,
    dropped: droppedText(diagram.dropped),
  };
}

const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

// `dropped` (src/analysis.rs, `Dropped`) in words: "Left out 2 nodes, 1 edge and 4 citations;
// 3 texts shortened; the reply was cut", or null when it is absent or all zero.
export function droppedText(dropped) {
  if (!dropped) return null;

  const left = [
    dropped.nodes && plural(dropped.nodes, "node"),
    dropped.edges && plural(dropped.edges, "edge"),
    dropped.groups && plural(dropped.groups, "group"),
    dropped.anchors && plural(dropped.anchors, "citation"),
  ].filter(Boolean);
  const parts = [];
  if (left.length) parts.push(`Left out ${left.join(", ").replace(/, ([^,]*)$/, " and $1")}`);
  if (dropped.shortened) parts.push(`${plural(dropped.shortened, "text")} shortened`);
  if (dropped.replyCut) parts.push("the reply was cut to its last 2 MiB");

  return parts.length ? parts.join("; ") : null;
}

// The ids of `diagram`'s nodes that `query` matches, case-insensitively, best first: those
// whose label starts with it, then those whose label holds it, then those whose summary does.
// Each group keeps the diagram's order.
export function searchNodes(diagram, query) {
  const wanted = query.trim().toLowerCase();
  if (!wanted) return [];

  const ranked = [[], [], []];
  for (const node of diagram.nodes) {
    const label = node.label.toLowerCase();
    if (label.startsWith(wanted)) ranked[0].push(node.id);
    else if (label.includes(wanted)) ranked[1].push(node.id);
    else if (node.summary.toLowerCase().includes(wanted)) ranked[2].push(node.id);
  }

  return ranked.flat();
}

// The id of the diagram node `nodeId` (`D2.3`) is in (`D2`).
export const diagramOf = (nodeId) => nodeId.slice(0, nodeId.indexOf("."));

// The diagrams from the top level down to `diagram`, through each one's parent node, as
// `[{ id, title }]`. A parent missing from `analysis` ends the walk; the file's check rules out
// loops (src/analysis.rs, "Invariants"), and a seen diagram ends it too.
export function breadcrumb(analysis, diagram) {
  const byId = new Map(analysis.diagrams.map((each) => [each.id, each]));
  const trail = [];
  const seen = new Set();
  for (let at = diagram; at && !seen.has(at.id); at = at.parent && byId.get(diagramOf(at.parent))) {
    seen.add(at.id);
    trail.unshift({ id: at.id, title: at.title });
  }

  return trail;
}

// The diagram under node `nodeId`, the one its dialog's Open button opens, or null.
export function childDiagram(analysis, nodeId) {
  return analysis.diagrams.find((diagram) => diagram.parent === nodeId) ?? null;
}

const clamp = (value, min, max) => Math.min(Math.max(value, min), max);

// The pan and zoom that shows all of `positioned` centred in `viewport` (`{ width, height }`
// in CSS px), as `{ x, y, scale }`: the diagram's (0, 0) drawn at (x, y). Never above zoom 1,
// so a small diagram is not blown up.
export function fitTransform(positioned, viewport) {
  const fits = Math.min(viewport.width / positioned.width, viewport.height / positioned.height);
  const scale = clamp(fits, ZOOM_MIN, 1);
  return {
    x: (viewport.width - positioned.width * scale) / 2,
    y: (viewport.height - positioned.height * scale) / 2,
    scale,
  };
}

// `transform`, chosen in a viewport of size `from`, for one of size `to`: a diagram shown whole
// stays whole, and any other keeps what was in the middle in the middle.
export function resizedTransform(positioned, from, to, transform) {
  const whole = fitTransform(positioned, from);
  if (["x", "y", "scale"].every((key) => Math.abs(whole[key] - transform[key]) < 0.01)) {
    return fitTransform(positioned, to);
  }

  return {
    x: transform.x + (to.width - from.width) / 2,
    y: transform.y + (to.height - from.height) / 2,
    scale: transform.scale,
  };
}

// `transform` with its zoom within ZOOM_MIN to ZOOM_MAX and its pan moved, if need be, so a
// node's centre is in `viewport`: no pan or zoom loses the whole diagram off screen. The node
// brought back is the nearest one, to its nearest edge of the viewport.
export function clampTransform(positioned, viewport, transform) {
  const scale = clamp(transform.scale, ZOOM_MIN, ZOOM_MAX);
  let best = null;
  let bestDistSq = Infinity;
  const check = (list) => {
    for (const box of list) {
      const cx = transform.x + (box.x + box.width / 2) * scale;
      const cy = transform.y + (box.y + box.height / 2) * scale;
      const dx = clamp(cx, 0, viewport.width) - cx;
      const dy = clamp(cy, 0, viewport.height) - cy;
      if (dx === 0 && dy === 0) return true;

      const distSq = dx * dx + dy * dy;
      if (distSq < bestDistSq) {
        bestDistSq = distSq;
        best = { dx, dy };
      }
    }
    return false;
  };
  if (check(positioned.nodes) || check(positioned.groups) || !best) return { ...transform, scale };

  return { x: transform.x + best.dx, y: transform.y + best.dy, scale };
}

// `transform` zoomed by `factor` about the viewport point `at` (`{ x, y }`), which stays where
// it is on screen, within the zoom limits.
export function zoomAt(transform, factor, at) {
  const scale = clamp(transform.scale * factor, ZOOM_MIN, ZOOM_MAX);
  const ratio = scale / transform.scale;
  return { x: at.x - (at.x - transform.x) * ratio, y: at.y - (at.y - transform.y) * ratio, scale };
}

// The pan that puts the centre of `box` at the centre of `viewport`, at `transform`'s zoom.
export function centreOn(box, viewport, transform) {
  return {
    x: viewport.width / 2 - (box.x + box.width / 2) * transform.scale,
    y: viewport.height / 2 - (box.y + box.height / 2) * transform.scale,
    scale: transform.scale,
  };
}

// Where code reference `anchor` points, whole: "src/a.rs:3-5", "src/a.rs", or "src/" for a
// folder; an unverified one, which has no target, by its path alone.
export function anchorPlace(anchor) {
  if (anchor.target === "folder") return `${anchor.path}/`;
  if (anchor.target !== "lines") return anchor.path;

  const { start, end } = anchor.lines;

  return `${anchor.path}:${start === end ? start : `${start}-${end}`}`;
}

// The notes of `notes` (`api/notes`) on the code `anchors` point at: on lines that overlap a
// reference's lines, anywhere in a file or folder a reference names whole, or on a whole file
// or folder a reference is in. A note on the whole repository is on no reference: it would be on
// every one. Unverified references point at nothing.
export function notesOn(notes, anchors) {
  const placed = anchors.filter((anchor) => anchor.state !== "unverified");
  const within = (path, folder) => path === folder || path.startsWith(`${folder}/`);
  const touches = (note, anchor) => {
    if (anchor.target === "folder") return within(note.path, anchor.path);
    if (note.target === "folder") return within(anchor.path, note.path);
    if (note.path !== anchor.path) return false;
    if (anchor.target !== "lines" || note.target !== "lines") return true;

    return note.lines.start <= anchor.lines.end && anchor.lines.start <= note.lines.end;
  };

  return notes.filter((note) => placed.some((anchor) => touches(note, anchor)));
}

// The arrow keys' directions, as the unit step along x and y.
const DIRECTIONS = {
  ArrowLeft: { x: -1, y: 0 },
  ArrowRight: { x: 1, y: 0 },
  ArrowUp: { x: 0, y: -1 },
  ArrowDown: { x: 0, y: 1 },
};

// The id of the node of `boxes` an arrow `key` moves to from node `fromId`: of those whose
// centre lies beyond it that way, the one nearest along the arrow, a step aside counting
// twice. Null when none lies that way, or for another key. From no node, the first.
export function nearestNode(boxes, fromId, key) {
  const direction = DIRECTIONS[key];
  if (!direction) return null;

  const from = boxes.find((box) => box.id === fromId);
  if (!from) return boxes[0]?.id ?? null;

  const centre = (box) => ({ x: box.x + box.width / 2, y: box.y + box.height / 2 });
  const origin = centre(from);
  let best = null;
  for (const box of boxes) {
    if (box === from) continue;

    const at = centre(box);
    const along = (at.x - origin.x) * direction.x + (at.y - origin.y) * direction.y;
    if (along <= 0) continue;

    const aside = Math.abs((at.x - origin.x) * direction.y + (at.y - origin.y) * direction.x);
    const cost = along + 2 * aside;
    if (!best || cost < best.cost) best = { id: box.id, cost };
  }

  return best?.id ?? null;
}

// The id of the node an arrow `key` moves to from `fromId` in `positioned` (`layoutDiagram`):
// among the cards and the boundaries, whose labels take focus as cards do, so an arrow from a
// boundary goes to what lies that way of it.
export function arrowTarget(positioned, fromId, key) {
  return nearestNode([...positioned.nodes, ...positioned.groups], fromId, key);
}

// Why analysis run `run` (`GET api/run`) stored nothing, in words, or null when it did or is
// still under way: the problem the server read from its reply (`noAnalysis`), or, for a run
// that failed (the agent did not start, refused, or exited), its `failed` entry's error.
export function runProblem(run) {
  if (run.problem) return run.problem;
  if (run.status !== "failed") return null;

  const failed = run.entries.findLast((entry) => entry.kind === "failed");

  return failed?.error ?? "The analysis run failed.";
}
