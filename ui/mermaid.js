// Pure-JS Mermaid diagram parser and DOM-safe SVG renderer for Markdown code blocks.
// Builds SVG nodes via `createElementNS` (never `innerHTML`) and reuses Postil's vendored
// `dagre` (ui/vendor/dagre.min.js) for flowchart and state diagram layout.

import { el } from "./dom.js";

const SVG_NS = "http://www.w3.org/2000/svg";
const DAGRE_SRC = "vendor/dagre.min.js";
let dagrePromise = null;
let svgIdCounter = 0;

function svgEl(tag, attrs = {}, text = "") {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== undefined && v !== null) node.setAttribute(k, String(v));
  }

  if (text) node.textContent = text;

  return node;
}

export function loadDagre() {
  if (typeof window === "undefined") return Promise.resolve(null);
  if (window.dagre) return Promise.resolve(window.dagre);
  if (dagrePromise) return dagrePromise;

  dagrePromise = new Promise((resolve) => {
    const onLoad = (scriptEl) => () => {
      if (window.dagre) {
        resolve(window.dagre);
      } else {
        scriptEl.remove();
        dagrePromise = null;
        resolve(null);
      }
    };
    const existing = document.querySelector(`script[src="${DAGRE_SRC}"]`);
    if (existing) {
      existing.addEventListener("load", onLoad(existing), { once: true });
      existing.addEventListener(
        "error",
        () => {
          existing.remove();
          dagrePromise = null;
          resolve(null);
        },
        { once: true },
      );

      return;
    }

    const script = document.createElement("script");
    script.src = DAGRE_SRC;
    script.addEventListener("load", onLoad(script), { once: true });
    script.addEventListener("error", () => {
      script.remove();
      dagrePromise = null;
      resolve(null);
    });
    document.head.append(script);
  });

  return dagrePromise;
}

// Parses a Mermaid diagram source into an IR, or returns `null` if unsupported / empty.
export function parseMermaid(source) {
  const lines = source
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "" && !l.startsWith("%%"));
  if (lines.length === 0) return null;

  const first = lines[0];
  const flowHeader = first.match(/^(?:flowchart|graph)(?:\s+(TB|TD|BT|RL|LR))?\b/i);
  if (flowHeader) {
    const rawDir = (flowHeader[1] || "TB").toUpperCase();
    const direction = rawDir === "TD" ? "TB" : rawDir;

    return parseFlowchart(lines.slice(1), direction);
  }

  if (/^sequenceDiagram\b/i.test(first)) {
    return parseSequence(lines.slice(1));
  }

  if (/^stateDiagram(?:-v2)?\b/i.test(first)) {
    return parseStateDiagram(lines.slice(1));
  }

  return null;
}

function cleanLabel(raw) {
  let text = raw.trim();
  if (
    (text.startsWith('"') && text.endsWith('"')) ||
    (text.startsWith("'") && text.endsWith("'"))
  ) {
    text = text.slice(1, -1);
  }
  return text.replace(/<br\s*\/?>/gi, "\n").replace(/\\n/g, "\n");
}

// Parses a node token like `A["My Label"]`, `B(Round)`, `C{Decide}`, `D[(DB)]`, or bare `E`.
function parseNodeToken(token) {
  const trimmed = token.trim();
  if (!trimmed) return null;

  const idMatch = trimmed.match(/^([A-Za-z0-9_.-]+)\s*(.*)$/);
  if (!idMatch) return null;

  const id = idMatch[1];
  const rest = idMatch[2].trim();
  if (!rest) return { id, label: null, shape: null };

  const patterns = [
    [/^\(\[([\s\S]*)\]\)$/, "stadium"],
    [/^\(\(([\s\S]*)\)\)$/, "circle"],
    [/^\[\(([\s\S]*)\)\]$/, "cylinder"],
    [/^\[\[([\s\S]*)\]\]$/, "subroutine"],
    [/^\[\/([\s\S]*)\/\]$/, "rect"],
    [/^\[\\([\s\S]*)\\\]$/, "rect"],
    [/^>([\s\S]*)\]$/, "rect"],
    [/^\[([\s\S]*)\]$/, "rect"],
    [/^\(([\s\S]*)\)$/, "round"],
    [/^\{\{([\s\S]*)\}\}$/, "diamond"],
    [/^\{([\s\S]*)\}$/, "diamond"],
  ];
  for (const [regex, shape] of patterns) {
    const m = rest.match(regex);
    if (m) return { id, label: cleanLabel(m[1]), shape };
  }

  return { id, label: null, shape: null };
}

// Splits a statement containing chained edges into `{ segments, connectors }`, scanning outside
// quotes and node brackets (`[...]`, `(...)`, `{...}`) so arrows inside node labels are kept
// intact and spaceless edges like `A-->B` or `A-->|ok|B` are parsed cleanly.
function splitFlowChain(line) {
  const segments = [];
  const connectors = [];
  let segStart = 0;
  let inQuote = false;
  let parenDepth = 0;
  let bracketDepth = 0;
  let braceDepth = 0;

  // A label is at most about 500 characters: unbounded, a line of many ` -- ` with no closing
  // arrow had each read to its end, which grows as the square of the line. Sticky `/y` avoids
  // copying `line.slice(i)` on every character.
  const labeledRe =
    /(?:\s+--\s+([^-][^>]{0,500}?)\s+(-->|---)\s+|\s+-\.\s+([^.]{0,500}?)\s+(\.->|\.-)\s+|\s+==\s+([^=]{0,500}?)\s+(==>|===)\s+)/y;
  const plainRe = /\s*(<-->|-->|---|-\.->|-\.-|==>|===|o--o|x--x)(?:\|([^|]*)\|)?\s*/y;

  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (ch === '"') {
      inQuote = !inQuote;
      continue;
    }

    if (inQuote) continue;

    if (ch === "(") {
      parenDepth += 1;
      continue;
    }

    if (ch === ")" && parenDepth > 0) {
      parenDepth -= 1;
      continue;
    }

    if (ch === "[") {
      bracketDepth += 1;
      continue;
    }

    if (ch === "]" && bracketDepth > 0) {
      bracketDepth -= 1;
      continue;
    }

    if (ch === "{") {
      braceDepth += 1;
      continue;
    }

    if (ch === "}" && braceDepth > 0) {
      braceDepth -= 1;
      continue;
    }

    if (parenDepth > 0 || bracketDepth > 0 || braceDepth > 0) continue;
    // Within a run of blanks only its first can start a connector, every pattern taking the
    // run whole: tried at each, a long run is read again from each, which grows as its square.
    if (i - 1 > segStart && /\s/.test(ch) && /\s/.test(line[i - 1])) continue;

    labeledRe.lastIndex = i;
    const labeled = labeledRe.exec(line);
    if (labeled && i > segStart) {
      segments.push(line.slice(segStart, i).trim());
      if (labeled[1] !== undefined) {
        connectors.push({
          label: cleanLabel(labeled[1]),
          style: "solid",
          arrow: labeled[2].endsWith(">") ? "end" : "none",
        });
      } else if (labeled[3] !== undefined) {
        connectors.push({
          label: cleanLabel(labeled[3]),
          style: "dotted",
          arrow: labeled[4].endsWith(">") ? "end" : "none",
        });
      } else {
        connectors.push({
          label: cleanLabel(labeled[5]),
          style: "thick",
          arrow: labeled[6].endsWith(">") ? "end" : "none",
        });
      }

      i += labeled[0].length - 1;
      segStart = i + 1;
      continue;
    }

    plainRe.lastIndex = i;
    const plain = plainRe.exec(line);
    if (plain && i > segStart) {
      const op = plain[1];
      const label = plain[2] !== undefined ? cleanLabel(plain[2]) : "";
      const style = op.startsWith("-.") ? "dotted" : op.startsWith("==") ? "thick" : "solid";
      const arrow =
        op.startsWith("<") && op.includes(">") ? "both" : op.includes(">") ? "end" : "none";
      segments.push(line.slice(segStart, i).trim());
      connectors.push({ label, style, arrow });
      i += plain[0].length - 1;
      segStart = i + 1;
    }
  }

  segments.push(line.slice(segStart).trim());

  return { segments, connectors };
}

function parseFlowchart(lines, direction) {
  const nodes = new Map();
  const edges = [];
  const subgraphs = [];
  const sgStack = [];

  const ensureNode = (spec) => {
    if (!spec) return null;

    const existing = nodes.get(spec.id);
    if (existing) {
      if (spec.label !== null) existing.label = spec.label;
      if (spec.shape !== null) existing.shape = spec.shape;
    } else {
      nodes.set(spec.id, {
        id: spec.id,
        label: spec.label ?? spec.id,
        shape: spec.shape ?? "rect",
      });
    }

    if (sgStack.length > 0) {
      sgStack[sgStack.length - 1].nodes.add(spec.id);
    }

    return spec.id;
  };

  // Expand `;`-separated statements on a single line (outside quotes)
  const statements = [];
  for (const line of lines) {
    let cur = "";
    let inQuote = false;
    for (let i = 0; i < line.length; i += 1) {
      const ch = line[i];
      if (ch === '"') inQuote = !inQuote;
      if (ch === ";" && !inQuote) {
        if (cur.trim()) statements.push(cur.trim());
        cur = "";
      } else {
        cur += ch;
      }
    }

    if (cur.trim()) statements.push(cur.trim());
  }

  for (const stmt of statements) {
    // A keyword is a whole word: `click-handler --> x` is an edge from a node so named.
    if (/^(?:classDef|class|style|linkStyle|click)\b(?!-)/i.test(stmt)) continue;

    const dirMatch = stmt.match(/^direction\s+(TB|TD|BT|RL|LR)\b/i);
    if (dirMatch) {
      if (sgStack.length === 0) {
        direction = dirMatch[1].toUpperCase() === "TD" ? "TB" : dirMatch[1].toUpperCase();
      }
      continue;
    }

    const sgMatch = stmt.match(/^subgraph\s+(.*)$/i);
    if (sgMatch) {
      const rest = sgMatch[1].trim();
      const idTitle = rest.match(/^([A-Za-z0-9_.-]+)\s*\[([\s\S]*)\]$/);
      const sg = {
        id: idTitle ? idTitle[1] : `sg_${subgraphs.length}`,
        title: cleanLabel(idTitle ? idTitle[2] : rest || "Group"),
        nodes: new Set(),
      };
      subgraphs.push(sg);
      sgStack.push(sg);
      continue;
    }

    if (/^end$/i.test(stmt)) {
      sgStack.pop();
      continue;
    }

    const { segments, connectors } = splitFlowChain(stmt);
    if (connectors.length === 0) {
      const spec = parseNodeToken(stmt);
      if (spec) ensureNode(spec);
      continue;
    }

    const groups = segments.map((seg) =>
      seg
        .split(/\s+&\s+/)
        .map((part) => ensureNode(parseNodeToken(part)))
        .filter(Boolean),
    );
    for (let i = 0; i < connectors.length; i += 1) {
      const froms = groups[i] ?? [];
      const tos = groups[i + 1] ?? [];
      for (const from of froms) {
        for (const to of tos) {
          edges.push({ from, to, ...connectors[i] });
        }
      }
    }
  }

  if (nodes.size === 0) return null;

  return { kind: "flowchart", direction, nodes, edges, subgraphs };
}

function parseStateDiagram(lines) {
  const nodes = new Map();
  const edges = [];
  let direction = "TB";
  let startCount = 0;
  let endCount = 0;

  const ensureState = (rawId, isStart) => {
    if (rawId === "[*]") {
      if (isStart) {
        const id = `__start_${(startCount += 1)}`;
        nodes.set(id, { id, label: "", shape: "dot" });
        return id;
      }

      const id = `__end_${(endCount += 1)}`;
      nodes.set(id, { id, label: "", shape: "endDot" });

      return id;
    }
    if (!nodes.has(rawId)) {
      nodes.set(rawId, { id: rawId, label: rawId, shape: "round" });
    }
    return rawId;
  };

  // A note without a colon runs over lines until `end note`; its text is no state.
  let inNote = false;
  for (const line of lines) {
    if (inNote) {
      if (/^end\s+note$/i.test(line)) inNote = false;
      continue;
    }

    // Keywords are whole words: `Notify --> Sent` and `StyleCheck --> Done` are states.
    if (/^note\b(?!-)/i.test(line)) {
      if (!line.includes(":")) inNote = true;
      continue;
    }

    if (/^(?:classDef|class|style)\b(?!-)|^[{}]/i.test(line)) continue;

    const dir = line.match(/^direction\s+(TB|TD|BT|RL|LR)\b/i);
    if (dir) {
      direction = dir[1].toUpperCase() === "TD" ? "TB" : dir[1].toUpperCase();
      continue;
    }

    const stateAlias = line.match(/^state\s+"([^"]+)"\s+as\s+([A-Za-z0-9_.-]+)$/i);
    if (stateAlias) {
      nodes.set(stateAlias[2], {
        id: stateAlias[2],
        label: cleanLabel(stateAlias[1]),
        shape: "round",
      });
      continue;
    }

    const trans = line.match(
      /^(\[\*\]|[A-Za-z0-9_.-]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_.-]+)(?:\s*:\s*(.*))?$/,
    );
    if (trans) {
      const from = ensureState(trans[1], true);
      const to = ensureState(trans[2], false);
      edges.push({
        from,
        to,
        label: trans[3] ? cleanLabel(trans[3]) : "",
        style: "solid",
        arrow: "end",
      });
      continue;
    }

    const desc = line.match(/^([A-Za-z0-9_.-]+)\s*:\s*(.+)$/);
    if (desc) {
      const existing = nodes.get(desc[1]);
      if (existing) existing.label = `${existing.label}\n${cleanLabel(desc[2])}`;
      else nodes.set(desc[1], { id: desc[1], label: cleanLabel(desc[2]), shape: "round" });
    }
  }

  if (nodes.size === 0) return null;

  return { kind: "flowchart", direction, nodes, edges, subgraphs: [] };
}

function parseSequence(lines) {
  const participantMap = new Map();
  const participants = [];
  const events = [];

  const ensureParticipant = (id, label = null, actor = false) => {
    const existing = participantMap.get(id);
    if (existing) {
      if (label) existing.label = label;
      if (actor) existing.actor = true;

      return existing;
    }

    const p = { id, label: label || id, actor };
    participantMap.set(id, p);
    participants.push(p);

    return p;
  };

  for (const line of lines) {
    if (/^(?:autonumber|activate|deactivate|title|box|end\s+box)\b(?!-)/i.test(line)) continue;

    const decl = line.match(/^(participant|actor)\s+([A-Za-z0-9_.-]+)(?:\s+as\s+(.+))?$/i);
    if (decl) {
      ensureParticipant(
        decl[2],
        decl[3] ? cleanLabel(decl[3]) : decl[2],
        decl[1].toLowerCase() === "actor",
      );
      continue;
    }

    // The names' class holds the blanks before the colon: a `\s*` after it had a long run of
    // blanks with no colon read once from each of its blanks, which grows as its square.
    const note = line.match(
      /^Note\s+(left of|right of|over)\s+([A-Za-z0-9_.,-][A-Za-z0-9_.,\s-]*):\s*(.*)$/i,
    );
    if (note) {
      const targets = note[2]
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      if (targets.length === 0) continue;

      for (const t of targets) ensureParticipant(t);
      events.push({
        type: "note",
        place: note[1].toLowerCase(),
        targets,
        text: cleanLabel(note[3]),
      });
      continue;
    }

    // A frame's keyword is a word of its own: `Parser->>DB: query` is a message from Parser,
    // and `Android->>Server: hi` one from Android.
    const frameStart = line.match(/^(loop|alt|opt|par|critical|break)(?:\s+(.*))?$/i);
    if (frameStart) {
      events.push({
        type: "frameStart",
        kind: frameStart[1].toLowerCase(),
        label: cleanLabel(frameStart[2] ?? ""),
      });
      continue;
    }

    const frameElse = line.match(/^(else|and)(?:\s+(.*))?$/i);
    if (frameElse) {
      events.push({ type: "frameElse", label: cleanLabel(frameElse[2] ?? "") });
      continue;
    }

    if (/^end$/i.test(line)) {
      events.push({ type: "frameEnd" });
      continue;
    }

    const msg = line.match(
      /^([A-Za-z0-9_.]+(?:-[A-Za-z0-9_.]+)*)\s*(-->>|->>|-->|->|--x|-x|--\)|-\))([+-])?\s*([A-Za-z0-9_.]+(?:-[A-Za-z0-9_.]+)*)\s*:\s*(.*)$/,
    );
    if (msg) {
      ensureParticipant(msg[1]);
      ensureParticipant(msg[4]);
      events.push({
        type: "message",
        from: msg[1],
        to: msg[4],
        dashed: msg[2].startsWith("--"),
        cross: msg[2].endsWith("x"),
        text: cleanLabel(msg[5]),
      });
    }
  }

  if (participants.length === 0 || events.length === 0) return null;

  return { kind: "sequence", participants, events };
}

// Renders a parsed Mermaid IR to an SVG DOM element using `createElementNS`.
export function renderMermaidSvg(parsed, dagre = null) {
  if (!parsed) return null;
  if (parsed.kind === "sequence") return renderSequenceSvg(parsed);
  return renderFlowchartSvg(parsed, dagre);
}

// The length of the longest of `lines`. Not `Math.max(...lengths)`: a label of a hundred
// thousand lines would be as many arguments, more than a call takes.
function longest(lines) {
  return lines.reduce((most, line) => Math.max(most, line.length), 0);
}

function measureNode(node) {
  if (node.shape === "dot") return { width: 18, height: 18 };
  if (node.shape === "endDot") return { width: 22, height: 22 };

  const lines = node.label.split("\n");
  const maxChars = Math.max(4, longest(lines));
  let width = Math.max(76, Math.min(240, Math.ceil(maxChars * 7.4 + 28)));
  let height = Math.max(34, lines.length * 16 + 18);
  if (node.shape === "diamond") {
    width = Math.ceil(width * 1.25);
    height = Math.ceil(height * 1.35);
  } else if (node.shape === "circle") {
    const d = Math.max(width, height, 48);
    width = d;
    height = d;
  } else if (node.shape === "cylinder") {
    height += 12;
  }

  return { width, height };
}

// The largest flowchart laid out by dagre, on the page's one thread: its time grows much faster
// than the graph (1.3 s for 310 nodes, 36 s for 1,200, measured 2026-12-08). Past it, a block
// of Markdown anyone wrote (an issue, a memory) is drawn with the simple layout below.
const DAGRE_MAX_NODES = 150;
const DAGRE_MAX_EDGES = 400;

function layoutFlowchart(parsed, dagre) {
  const boxes = new Map();
  const routes = [];
  const sizes = new Map();
  for (const node of parsed.nodes.values()) {
    sizes.set(node.id, measureNode(node));
  }

  const small = parsed.nodes.size <= DAGRE_MAX_NODES && parsed.edges.length <= DAGRE_MAX_EDGES;
  if (small && dagre?.graphlib?.Graph && dagre?.layout) {
    try {
      const g = new dagre.graphlib.Graph({ compound: false, multigraph: true });
      g.setGraph({
        rankdir: parsed.direction,
        nodesep: 32,
        ranksep: 44,
        edgesep: 18,
        marginx: 20,
        marginy: 20,
      });
      g.setDefaultEdgeLabel(() => ({}));

      // Map every raw node id to an opaque index key (`n0`, `n1`, ...) before passing it to
      // dagre's graphlib: vendored graphlib stores node/edge maps on plain `{}` objects, so raw
      // ids like `__proto__`, `constructor`, or `toString` can pollute `Object.prototype`.
      const dagreIds = new Map();
      const dagreId = (raw) => {
        let key = dagreIds.get(raw);
        if (key === undefined) {
          key = `n${dagreIds.size}`;
          dagreIds.set(raw, key);
        }
        return key;
      };
      for (const node of parsed.nodes.values()) {
        const size = sizes.get(node.id);
        g.setNode(dagreId(node.id), { width: size.width, height: size.height });
      }

      parsed.edges.forEach((edge, i) => {
        const labelLines = edge.label ? edge.label.split("\n") : [];
        const lw = edge.label ? longest(labelLines) * 6.6 + 16 : 0;
        const lh = edge.label ? labelLines.length * 14 + 8 : 0;
        g.setEdge(
          dagreId(edge.from),
          dagreId(edge.to),
          { width: lw, height: lh, labelpos: "c" },
          `e${i}`,
        );
      });
      dagre.layout(g);
      for (const node of parsed.nodes.values()) {
        const pos = g.node(dagreId(node.id));
        boxes.set(node.id, {
          x: pos.x - pos.width / 2,
          y: pos.y - pos.height / 2,
          width: pos.width,
          height: pos.height,
          cx: pos.x,
          cy: pos.y,
        });
      }

      parsed.edges.forEach((edge, i) => {
        const data = g.edge({ v: dagreId(edge.from), w: dagreId(edge.to), name: `e${i}` });
        routes.push({
          edge,
          points: data?.points ?? [],
          labelX: data?.x,
          labelY: data?.y,
        });
      });

      return { boxes, routes };
    } catch {
      // Fall through to simple grid layout if dagre rejects an unusual graph shape.
    }
  }

  // Fallback layout when dagre is not available, or the graph is past its limit.
  const horizontal = parsed.direction === "LR" || parsed.direction === "RL";
  let cursor = 20;
  for (const node of parsed.nodes.values()) {
    const size = sizes.get(node.id);
    const x = horizontal ? cursor : 20;
    const y = horizontal ? 20 : cursor;
    boxes.set(node.id, {
      x,
      y,
      width: size.width,
      height: size.height,
      cx: x + size.width / 2,
      cy: y + size.height / 2,
    });
    cursor += (horizontal ? size.width : size.height) + 44;
  }

  for (const edge of parsed.edges) {
    const a = boxes.get(edge.from);
    const b = boxes.get(edge.to);
    if (!a || !b) continue;

    routes.push({
      edge,
      points: [
        { x: a.cx, y: a.cy },
        { x: b.cx, y: b.cy },
      ],
      labelX: (a.cx + b.cx) / 2,
      labelY: (a.cy + b.cy) / 2,
    });
  }

  return { boxes, routes };
}

function smoothPath(points) {
  if (points.length === 0) return "";
  if (points.length === 1) return `M ${points[0].x} ${points[0].y}`;

  if (points.length === 2) {
    return `M ${points[0].x} ${points[0].y} L ${points[1].x} ${points[1].y}`;
  }

  let d = `M ${points[0].x} ${points[0].y}`;
  for (let i = 1; i < points.length - 1; i += 1) {
    const mx = (points[i].x + points[i + 1].x) / 2;
    const my = (points[i].y + points[i + 1].y) / 2;
    d += ` Q ${points[i].x} ${points[i].y} ${mx} ${my}`;
  }

  const last = points[points.length - 1];
  d += ` L ${last.x} ${last.y}`;

  return d;
}

function renderFlowchartSvg(parsed, dagre) {
  const { boxes, routes } = layoutFlowchart(parsed, dagre);
  const markerId = `md-arrow-${(svgIdCounter += 1)}`;
  const startMarkerId = `md-arrow-start-${svgIdCounter}`;

  // Compute bounding box including subgraphs and edge points
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const expand = (x, y) => {
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
  };
  for (const b of boxes.values()) {
    expand(b.x, b.y);
    expand(b.x + b.width, b.y + b.height);
  }

  for (const r of routes) {
    for (const pt of r.points) expand(pt.x, pt.y);
  }

  if (!Number.isFinite(minX)) return null;

  const sgRects = [];
  for (const sg of parsed.subgraphs) {
    let sx0 = Infinity;
    let sy0 = Infinity;
    let sx1 = -Infinity;
    let sy1 = -Infinity;
    for (const id of sg.nodes) {
      const b = boxes.get(id);
      if (!b) continue;

      sx0 = Math.min(sx0, b.x);
      sy0 = Math.min(sy0, b.y);
      sx1 = Math.max(sx1, b.x + b.width);
      sy1 = Math.max(sy1, b.y + b.height);
    }

    if (sx0 < Infinity) {
      const rect = {
        title: sg.title,
        x: sx0 - 14,
        y: sy0 - 28,
        width: sx1 - sx0 + 28,
        height: sy1 - sy0 + 42,
      };
      sgRects.push(rect);
      expand(rect.x, rect.y);
      expand(rect.x + rect.width, rect.y + rect.height);
    }
  }

  const pad = 16;
  const vbX = Math.floor(minX - pad);
  const vbY = Math.floor(minY - pad);
  const vbW = Math.max(120, Math.ceil(maxX - minX + pad * 2));
  const vbH = Math.max(80, Math.ceil(maxY - minY + pad * 2));

  const svg = svgEl("svg", {
    class: "md-mermaid-svg",
    viewBox: `${vbX} ${vbY} ${vbW} ${vbH}`,
    width: vbW,
    height: vbH,
    role: "img",
    "aria-label": "Mermaid flowchart diagram",
  });

  const defs = svgEl("defs");
  const marker = svgEl("marker", {
    id: markerId,
    viewBox: "0 0 10 10",
    refX: 8.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  marker.append(svgEl("path", { d: "M 0 1.5 L 9 5 L 0 8.5 z", class: "md-mermaid-arrow" }));
  const startMarker = svgEl("marker", {
    id: startMarkerId,
    viewBox: "0 0 10 10",
    refX: 1.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  startMarker.append(svgEl("path", { d: "M 9 1.5 L 0 5 L 9 8.5 z", class: "md-mermaid-arrow" }));
  defs.append(marker, startMarker);
  svg.append(defs);

  // 1. Subgraphs
  for (const sg of sgRects) {
    const g = svgEl("g", { class: "md-mermaid-subgraph" });
    g.append(
      svgEl("rect", {
        x: sg.x,
        y: sg.y,
        width: sg.width,
        height: sg.height,
        rx: 8,
      }),
      svgEl("text", { x: sg.x + 10, y: sg.y + 17, class: "md-mermaid-sg-title" }, sg.title),
    );
    svg.append(g);
  }

  // 2. Edges
  for (const r of routes) {
    if (r.points.length < 2) continue;

    const cls =
      r.edge.style === "dotted"
        ? "md-mermaid-edge dotted"
        : r.edge.style === "thick"
          ? "md-mermaid-edge thick"
          : "md-mermaid-edge";
    const attrs = { d: smoothPath(r.points), class: cls };
    if (r.edge.arrow === "end" || r.edge.arrow === "both") {
      attrs["marker-end"] = `url(#${markerId})`;
    }

    if (r.edge.arrow === "both") {
      attrs["marker-start"] = `url(#${startMarkerId})`;
    }

    svg.append(svgEl("path", attrs));

    if (r.edge.label) {
      const mid = r.points[Math.floor(r.points.length / 2)];
      const lx = r.labelX ?? mid.x;
      const ly = r.labelY ?? mid.y;
      const lines = r.edge.label.split("\n");
      const tw = longest(lines) * 6.6 + 12;
      const th = lines.length * 14 + 6;
      const lg = svgEl("g", { class: "md-mermaid-edge-label" });
      lg.append(
        svgEl("rect", {
          x: lx - tw / 2,
          y: ly - th / 2,
          width: tw,
          height: th,
          rx: 4,
        }),
      );
      appendCenteredText(lg, lines, lx, ly, "md-mermaid-edge-text", 14);
      svg.append(lg);
    }
  }

  // 3. Nodes
  for (const node of parsed.nodes.values()) {
    const b = boxes.get(node.id);
    if (!b) continue;

    const g = svgEl("g", { class: `md-mermaid-node shape-${node.shape}` });
    if (node.shape === "dot") {
      g.append(svgEl("circle", { cx: b.cx, cy: b.cy, r: 7, class: "md-mermaid-dot" }));
    } else if (node.shape === "endDot") {
      g.append(
        svgEl("circle", { cx: b.cx, cy: b.cy, r: 9, class: "md-mermaid-end-outer" }),
        svgEl("circle", { cx: b.cx, cy: b.cy, r: 5, class: "md-mermaid-dot" }),
      );
    } else if (node.shape === "diamond") {
      const pts = `${b.cx},${b.y} ${b.x + b.width},${b.cy} ${b.cx},${b.y + b.height} ${b.x},${b.cy}`;
      g.append(svgEl("polygon", { points: pts }));
    } else if (node.shape === "circle") {
      g.append(svgEl("circle", { cx: b.cx, cy: b.cy, r: Math.min(b.width, b.height) / 2 }));
    } else if (node.shape === "cylinder") {
      const rx = b.width / 2;
      const ry = 7;
      const topY = b.y + ry;
      const botY = b.y + b.height - ry;
      const d = `M ${b.x} ${topY} A ${rx} ${ry} 0 0 1 ${b.x + b.width} ${topY} L ${b.x + b.width} ${botY} A ${rx} ${ry} 0 0 1 ${b.x} ${botY} Z`;
      g.append(
        svgEl("path", { d }),
        svgEl("ellipse", { cx: b.cx, cy: topY, rx, ry, class: "md-mermaid-cyl-top" }),
      );
    } else {
      const rx = node.shape === "stadium" ? b.height / 2 : node.shape === "round" ? 10 : 5;
      g.append(svgEl("rect", { x: b.x, y: b.y, width: b.width, height: b.height, rx }));
      if (node.shape === "subroutine") {
        g.append(
          svgEl("line", { x1: b.x + 8, y1: b.y, x2: b.x + 8, y2: b.y + b.height }),
          svgEl("line", {
            x1: b.x + b.width - 8,
            y1: b.y,
            x2: b.x + b.width - 8,
            y2: b.y + b.height,
          }),
        );
      }
    }

    if (node.label) {
      appendCenteredText(g, node.label.split("\n"), b.cx, b.cy, "md-mermaid-label", 15);
    }

    svg.append(g);
  }

  return svg;
}

function appendCenteredText(parent, lines, cx, cy, className, lineHeight) {
  const startY = cy - ((lines.length - 1) * lineHeight) / 2;
  const text = svgEl("text", {
    x: cx,
    y: startY,
    class: className,
    "text-anchor": "middle",
    "dominant-baseline": "central",
  });
  lines.forEach((line, i) => {
    const tspan = svgEl("tspan", { x: cx, dy: i === 0 ? 0 : lineHeight }, line);
    text.append(tspan);
  });
  parent.append(text);
}

function renderSequenceSvg(parsed) {
  const markerId = `md-seq-arrow-${(svgIdCounter += 1)}`;
  const { participants, events } = parsed;
  const padX = 24;
  const headerH = 34;
  const topY = 16;

  // Measure participant boxes and spacing
  const widths = participants.map((p) => {
    const maxLine = Math.max(4, longest(p.label.split("\n")));
    return Math.max(88, Math.min(180, Math.ceil(maxLine * 7.4 + 24)));
  });
  const gap = 46;
  const centers = new Map();
  let curX = padX;
  participants.forEach((p, i) => {
    centers.set(p.id, curX + widths[i] / 2);
    curX += widths[i] + gap;
  });
  const totalW = Math.max(200, curX - gap + padX);

  // Assign vertical positions to events and track frames
  let curY = topY + headerH + 28;
  const laidEvents = [];
  const openFrames = [];
  const closedFrames = [];

  for (const ev of events) {
    if (ev.type === "frameStart") {
      const frame = { kind: ev.kind, label: ev.label, y0: curY - 10, dividers: [] };
      openFrames.push(frame);
      curY += 26;
    } else if (ev.type === "frameElse") {
      const top = openFrames.at(-1);
      if (top) top.dividers.push({ y: curY, label: ev.label });
      curY += 24;
    } else if (ev.type === "frameEnd") {
      const done = openFrames.pop();
      if (done) {
        done.y1 = curY + 4;
        closedFrames.push(done);
        curY += 16;
      }
    } else if (ev.type === "note") {
      const lines = ev.text.split("\n");
      const h = Math.max(28, lines.length * 15 + 12);
      laidEvents.push({ ...ev, y: curY, height: h });
      curY += h + 18;
    } else if (ev.type === "message") {
      const selfLoop = ev.from === ev.to;
      const lines = ev.text.split("\n");
      const textH = lines.length * 14;
      laidEvents.push({ ...ev, y: curY + textH, selfLoop });
      curY += textH + (selfLoop ? 42 : 28);
    }
  }

  while (openFrames.length > 0) {
    const done = openFrames.pop();
    done.y1 = curY;
    closedFrames.push(done);
  }

  const footerY = curY + 10;
  const totalH = footerY + headerH + 16;

  const svg = svgEl("svg", {
    class: "md-mermaid-svg",
    viewBox: `0 0 ${totalW} ${totalH}`,
    width: totalW,
    height: totalH,
    role: "img",
    "aria-label": "Mermaid sequence diagram",
  });

  const defs = svgEl("defs");
  const marker = svgEl("marker", {
    id: markerId,
    viewBox: "0 0 10 10",
    refX: 8.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  marker.append(svgEl("path", { d: "M 0 1.5 L 9 5 L 0 8.5 z", class: "md-mermaid-arrow" }));
  defs.append(marker);
  svg.append(defs);

  // 1. Frames (loop / alt / opt)
  for (const frame of closedFrames) {
    const fg = svgEl("g", { class: "md-mermaid-subgraph" });
    fg.append(
      svgEl("rect", {
        x: padX - 10,
        y: frame.y0,
        width: totalW - (padX - 10) * 2,
        height: Math.max(30, frame.y1 - frame.y0),
        rx: 6,
      }),
      svgEl(
        "text",
        { x: padX, y: frame.y0 + 15, class: "md-mermaid-sg-title" },
        frame.label ? `${frame.kind} [${frame.label}]` : frame.kind,
      ),
    );
    for (const div of frame.dividers) {
      fg.append(
        svgEl("line", {
          x1: padX - 10,
          y1: div.y,
          x2: totalW - (padX - 10),
          y2: div.y,
          class: "md-mermaid-edge dotted",
        }),
      );
      if (div.label) {
        fg.append(
          svgEl("text", { x: padX, y: div.y + 14, class: "md-mermaid-sg-title" }, `[${div.label}]`),
        );
      }
    }

    svg.append(fg);
  }

  // 2. Lifelines & participant header/footer boxes
  participants.forEach((p, i) => {
    const cx = centers.get(p.id);
    const w = widths[i];
    svg.append(
      svgEl("line", {
        x1: cx,
        y1: topY + headerH,
        x2: cx,
        y2: footerY,
        class: "md-mermaid-lifeline",
      }),
    );
    for (const y of [topY, footerY]) {
      const g = svgEl("g", { class: "md-mermaid-node shape-rect" });
      g.append(svgEl("rect", { x: cx - w / 2, y, width: w, height: headerH, rx: 6 }));
      appendCenteredText(g, p.label.split("\n"), cx, y + headerH / 2, "md-mermaid-label", 14);
      svg.append(g);
    }
  });

  // 3. Messages & Notes
  for (const ev of laidEvents) {
    if (ev.type === "note") {
      const xs = ev.targets.map((t) => centers.get(t)).filter((v) => v !== undefined);
      const minX = Math.min(...xs);
      const maxX = Math.max(...xs);
      const lines = ev.text.split("\n");
      const nw = Math.max(maxX - minX + 40, longest(lines) * 6.8 + 20);
      let nx = (minX + maxX) / 2 - nw / 2;
      if (ev.place === "left of") nx = minX - nw - 12;
      else if (ev.place === "right of") nx = maxX + 12;
      nx = Math.max(8, Math.min(totalW - nw - 8, nx));
      const ng = svgEl("g", { class: "md-mermaid-note" });
      ng.append(svgEl("rect", { x: nx, y: ev.y, width: nw, height: ev.height, rx: 4 }));
      appendCenteredText(ng, lines, nx + nw / 2, ev.y + ev.height / 2, "md-mermaid-edge-text", 14);
      svg.append(ng);
      continue;
    }

    const x1 = centers.get(ev.from);
    const x2 = centers.get(ev.to);
    const cls = ev.dashed ? "md-mermaid-edge dotted" : "md-mermaid-edge";
    if (ev.selfLoop) {
      const loopW = 34;
      const loopH = 22;
      svg.append(
        svgEl("path", {
          d: `M ${x1} ${ev.y} L ${x1 + loopW} ${ev.y} L ${x1 + loopW} ${ev.y + loopH} L ${x1} ${ev.y + loopH}`,
          class: cls,
          "marker-end": `url(#${markerId})`,
        }),
      );
      if (ev.text) {
        svg.append(
          svgEl(
            "text",
            { x: x1 + loopW + 6, y: ev.y + loopH / 2 + 4, class: "md-mermaid-edge-text" },
            ev.text,
          ),
        );
      }
    } else {
      const attrs = {
        x1,
        y1: ev.y,
        x2,
        y2: ev.y,
        class: cls,
      };
      if (!ev.cross) attrs["marker-end"] = `url(#${markerId})`;
      svg.append(svgEl("line", attrs));
      if (ev.cross) {
        svg.append(
          svgEl("path", {
            d: `M ${x2 - 4} ${ev.y - 4} L ${x2 + 4} ${ev.y + 4} M ${x2 + 4} ${ev.y - 4} L ${x2 - 4} ${ev.y + 4}`,
            class: "md-mermaid-edge",
          }),
        );
      }

      if (ev.text) {
        const midX = (x1 + x2) / 2;
        appendCenteredText(svg, ev.text.split("\n"), midX, ev.y - 10, "md-mermaid-edge-text", 13);
      }
    }
  }

  return svg;
}

// Builds a `.md-mermaid` container with Diagram/Source toggle for `fillMarkdown`.
// Returns `null` if `source` is not a supported Mermaid diagram (caller falls back to code).
export function renderMermaidBlock(source) {
  const parsed = parseMermaid(source);
  if (!parsed) return null;

  const wrap = el("div", "md-mermaid");
  const bar = el("div", "md-mermaid-bar");
  bar.append(el("span", "md-mermaid-badge", "mermaid"));
  const toggle = el("button", "md-mermaid-toggle", "Source");
  toggle.type = "button";
  bar.append(toggle);

  const stage = el("div", "md-mermaid-stage");
  const pre = el("pre", "run-code", source);
  pre.hidden = true;

  let showingSource = false;
  toggle.addEventListener("click", () => {
    showingSource = !showingSource;
    stage.hidden = showingSource;
    pre.hidden = !showingSource;
    toggle.textContent = showingSource ? "Diagram" : "Source";
  });

  const draw = (dagre) => {
    const svg = renderMermaidSvg(parsed, dagre);
    if (svg) stage.replaceChildren(svg);
  };

  if (parsed.kind === "sequence" || (typeof window !== "undefined" && window.dagre)) {
    draw(typeof window !== "undefined" ? window.dagre : null);
  } else {
    // Draw immediately with fallback layout, then upgrade once dagre finishes loading.
    draw(null);
    void loadDagre().then((dagre) => {
      if (dagre && stage.isConnected) draw(dagre);
    });
  }

  wrap.append(bar, stage, pre);

  return wrap;
}
