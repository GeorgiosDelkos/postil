// Reads Mermaid flowcharts and state diagrams, both as one graph of nodes and edges.

import { cleanLabel } from "./mermaid-text.js";

// The shapes of a node, by the brackets its label is in, the longer brackets first.
const SHAPES = [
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

// Parses a node token like `A["My Label"]`, `B(Round)`, `C{Decide}`, `D[(DB)]`, or bare `E`.
function parseNodeToken(token) {
  const named = token.trim().match(/^([A-Za-z0-9_.-]+)\s*(.*)$/);
  if (!named) return null;

  const id = named[1];
  for (const [pattern, shape] of SHAPES) {
    const inside = named[2].match(pattern);
    if (inside) return { id, label: cleanLabel(inside[1]), shape };
  }

  return { id, label: null, shape: null };
}

// What follows a node, and so shows that the `x` or `o` before it is one: `A---x --> B` is a line
// to `x`, not one that ends in a cross.
const AFTER_NODE = /\s*(?:&|<?(?:--|-\.|==)|[ox]--)/.source;

// The connectors of a chain, tried where one may start (sticky, `/y`): with its label between
// its two halves, as ` -- yes --> `, or as one arrow with its label after it, `-->|yes|`.
// A label between halves is at most about 500 characters: unbounded, a line of many ` -- ` with
// no closing arrow had each read to its end, which grows as the square of the line. It starts
// and ends with no blank: could it take some of the blanks around it, a long run of them was
// parted in every way there is, which froze the page. An arrow may be drawn longer, `---->`,
// and end in a cross or a circle, `--x`.
const LABELED = new RegExp(
  [
    /\s+--\s+(?:((?!--)\S(?:[^>]{0,500}?[^>\s])??)\s+)?(-{2,20}(?:>{1,2}|[xo](?!NEXT))|-{3,20})\s+/,
    /\s+-\.\s+(?:((?!\.-)\S(?:[^.]{0,500}?[^.\s])??)\s+)?(\.{1,20}-(?:>|[xo](?!NEXT))?)\s+/,
    /\s+==\s+(?:((?!==)\S(?:[^=]{0,500}?[^=\s])??)\s+)?(={2,20}(?:>|[xo](?!NEXT))|={3,20})\s+/,
  ]
    .map((pattern) => pattern.source)
    .join("|")
    .replaceAll("NEXT", AFTER_NODE),
  "y",
);
// Of a cross or a circle after a line that is one without it, `---x`, a blank follows: `A---ok`
// is a line to `ok`. Before a line, no name ends in it: `Box--x B` starts at `Box`.
const PLAIN = new RegExp(
  `\\s*(${[
    /<?-{2,}>{1,2}/,
    /<?-\.+->/,
    /<?={2,}>/,
    /(?<!\w)[ox]-{2,}[ox]/,
    /--[ox](?!NEXT)/,
    /(?:-{3,}|-\.+-|={2,})[ox](?=[\s|])(?!NEXT)/,
    /-{3,}/,
    /-\.+-/,
    /={3,}/,
  ]
    .map((pattern) => pattern.source)
    .join("|")
    .replaceAll("NEXT", AFTER_NODE)})(?:\\|([^|]*)\\|)?\\s*`,
  "y",
);

// The connector of `line` at `start`, as `{ length, label, style, arrow }`, or null.
function connectorAt(line, start) {
  LABELED.lastIndex = start;
  PLAIN.lastIndex = start;
  const labeled = LABELED.exec(line);
  const found = labeled ?? PLAIN.exec(line);
  if (!found) return null;

  const label = labeled ? (found[1] ?? found[3] ?? found[5]) : found[2];
  const arrow = labeled ? (found[2] ?? found[4] ?? found[6]) : found[1];

  return { length: found[0].length, label: cleanLabel(label ?? ""), ...lineOf(arrow) };
}

// How the line of `arrow`, a connector or its second half, is drawn.
function lineOf(arrow) {
  const style = arrow.includes(".") ? "dotted" : arrow.includes("=") ? "thick" : "solid";
  if (arrow.startsWith("<")) return { style, arrow: "both" };

  return { style, arrow: arrow.endsWith(">") ? "end" : "none" };
}

// Splits a statement of chained edges into its `segments` and the `connectors` between them, a
// segment the nodes that `&` joins there. Quotes and brackets are passed over, so an arrow or
// an `&` inside a label is kept, and an edge without spaces, `A-->B` or `A-->|ok|B`, is split
// too. Read once from end to end: a pattern for `&` and its blanks reads a long run of them
// again from each, which grows as its square.
function splitFlowChain(line) {
  const segments = [[]];
  const connectors = [];
  // How many of each bracket are open.
  const open = { "(": 0, "[": 0, "{": 0 };
  const opening = { ")": "(", "]": "[", "}": "{" };
  let segStart = 0;
  let nodeStart = 0;
  let inQuote = false;

  const inLabel = () => open["("] > 0 || open["["] > 0 || open["{"] > 0;
  // Whether the `>` at `i` opens a label as `[` does, `A>Label]`: right after a node's name, and
  // with a `]` to come. Any other is text (`n>5`, `<br>`), a link's being read with the link.
  // Only a node's first `>` can.
  const lastClose = line.lastIndexOf("]");
  let flagTried = -1;
  const opensFlag = (i) => {
    if (i > lastClose || inLabel() || flagTried === nodeStart) return false;
    flagTried = nodeStart;

    return /^\s*[A-Za-z0-9_.-]+$/.test(line.slice(nodeStart, i));
  };

  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i] === ">" && !inQuote && opensFlag(i) ? "[" : line[i];
    if (ch === '"') inQuote = !inQuote;
    if (ch === '"' || inQuote) continue;

    if (Object.hasOwn(open, ch)) {
      open[ch] += 1;
      continue;
    }

    if (open[opening[ch]] > 0) {
      open[opening[ch]] -= 1;
      continue;
    }

    if (i === segStart || inLabel()) continue;
    // Within a run of blanks only its first can start a connector, every pattern taking the
    // run whole: tried at each, a long run is read again from each, which grows as its square.
    if (i - 1 > segStart && /\s/.test(ch) && /\s/.test(line[i - 1])) continue;

    if (ch === "&" && /\s/.test(line[i - 1]) && /\s/.test(line[i + 1] ?? "")) {
      segments.at(-1).push(line.slice(nodeStart, i));
      nodeStart = i + 1;
      continue;
    }

    const found = connectorAt(line, i);
    if (!found) continue;

    const { length, ...connector } = found;
    segments.at(-1).push(line.slice(nodeStart, i));
    segments.push([]);
    connectors.push(connector);
    segStart = i + length;
    nodeStart = segStart;
    i = segStart - 1;
  }

  segments.at(-1).push(line.slice(nodeStart));

  return { segments, connectors };
}

// The statements of `line`, which `;` outside quotes parts.
function statementsOf(line) {
  const statements = [];
  let start = 0;
  let inQuote = false;
  for (let i = 0; i < line.length; i += 1) {
    if (line[i] === '"') inQuote = !inQuote;
    if (line[i] !== ";" || inQuote) continue;

    statements.push(line.slice(start, i));
    start = i + 1;
  }

  statements.push(line.slice(start));

  return statements.map((statement) => statement.trim()).filter(Boolean);
}

// The direction a `direction` statement sets, or null when `statement` is none.
function directionSet(statement) {
  const found = statement.match(/^direction\s+(TB|TD|BT|RL|LR)\b/i);

  return found ? directionNamed(found[1]) : null;
}

// The direction `name` names, in any case: `TD` is another name of `TB`.
export function directionNamed(name) {
  const direction = name.toUpperCase();

  return direction === "TD" ? "TB" : direction;
}

export function parseFlowchart(lines, headDirection) {
  const nodes = new Map();
  const edges = [];
  const subgraphs = [];
  // The subgraphs open at the statement read, the innermost last.
  const open = [];
  let direction = headDirection;

  // Notes the node `token` names, and gives its id, or null when it names none.
  const nodeOf = (token) => {
    const spec = parseNodeToken(token);
    if (!spec) return null;

    const { id, label, shape } = spec;
    const known = nodes.get(id);
    nodes.set(id, {
      id,
      label: label ?? known?.label ?? id,
      shape: shape ?? known?.shape ?? "rect",
    });
    open.at(-1)?.nodes.add(id);

    return id;
  };

  for (const statement of lines.flatMap(statementsOf)) {
    // A keyword is a whole word: `click-handler --> x` is an edge from a node so named.
    if (/^(?:classDef|class|style|linkStyle|click)\b(?!-)/i.test(statement)) continue;

    const set = directionSet(statement);
    if (set) {
      // One inside a subgraph is that subgraph's own, which is not drawn.
      if (open.length === 0) direction = set;
      continue;
    }

    const subgraph = statement.match(/^subgraph\s+(.*)$/i);
    if (subgraph) {
      const titled = subgraph[1].match(/^([A-Za-z0-9_.-]+)\s*\[([\s\S]*)\]$/);
      const title = cleanLabel(titled ? titled[2] : subgraph[1]);
      const group = { id: titled ? titled[1] : title, title, nodes: new Set() };
      subgraphs.push(group);
      open.push(group);
      continue;
    }

    if (/^end$/i.test(statement)) {
      open.pop();
      continue;
    }

    const { segments, connectors } = splitFlowChain(statement);
    if (connectors.length === 0) {
      nodeOf(statement);
      continue;
    }

    const groups = segments.map((tokens) => tokens.map(nodeOf).filter(Boolean));
    connectors.forEach((connector, i) => {
      for (const from of groups[i]) {
        for (const to of groups[i + 1]) edges.push({ from, to, ...connector });
      }
    });
  }

  if (nodes.size === 0) return null;

  joinSubgraphs(nodes, edges, subgraphs);

  return { kind: "flowchart", direction, nodes, edges, subgraphs };
}

// Has each edge from or to the id of a subgraph join one of the nodes inside it, as only nodes
// are laid out, and name the subgraph in `fromGroup` or `toGroup`, at whose frame it is drawn to
// end (mermaid-flowchart-view.js). The node its id made goes. The id stays a node's when its
// subgraph holds a node of that id, or no other node, or when an edge joins it to what it holds
// itself, which leaves no room between the two for the edge.
function joinSubgraphs(nodes, edges, subgraphs) {
  const named = new Map();
  for (const group of subgraphs) {
    const { id, nodes: inside } = group;
    if (nodes.has(id) && !inside.has(id) && !named.has(id)) named.set(id, group);
  }

  for (const id of overlapping(edges, named)) named.delete(id);

  const joined = new Map();
  for (const [id, group] of named) {
    const inside = [...group.nodes].filter((node) => !named.has(node));
    if (inside.length > 0) joined.set(id, { group, inside });
  }

  for (const id of joined.keys()) nodes.delete(id);
  for (const group of subgraphs) {
    for (const id of group.nodes) if (joined.has(id)) group.nodes.delete(id);
  }

  for (const edge of edges) {
    const from = joined.get(edge.from);
    const to = joined.get(edge.to);
    if (from) Object.assign(edge, { from: from.inside.at(-1), fromGroup: from.group });
    if (to) Object.assign(edge, { to: to.inside[0], toGroup: to.group });
  }
}

// The ids of the subgraphs `named` that one of `edges` joins to themselves, to a node they hold,
// or to a subgraph that holds one of theirs.
function overlapping(edges, named) {
  const found = new Set();
  for (const { from, to } of edges) {
    const start = named.get(from)?.nodes ?? new Set([from]);
    const end = named.get(to)?.nodes ?? new Set([to]);
    if (from === to || start.has(to) || end.has(from) || haveShared(start, end)) {
      found.add(from).add(to);
    }
  }

  return found;
}

function haveShared(one, other) {
  const [few, many] = one.size < other.size ? [one, other] : [other, one];
  for (const id of few) if (many.has(id)) return true;

  return false;
}

export function parseStateDiagram(lines) {
  const nodes = new Map();
  const edges = [];
  let direction = "TB";
  let starts = 0;
  let ends = 0;

  const addState = (id, label, shape = "round") => {
    nodes.set(id, { id, label, shape });
    return id;
  };
  // The state `name` on one side of a transition. `[*]` is the start on its left and the end on
  // its right, each time a dot of its own.
  const stateOf = (name, isStart) => {
    if (name === "[*]") {
      if (isStart) return addState(`__start_${(starts += 1)}`, "", "dot");

      return addState(`__end_${(ends += 1)}`, "", "endDot");
    }

    return nodes.has(name) ? name : addState(name, name);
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
      inNote = !line.includes(":");
      continue;
    }

    if (/^(?:classDef|class|style)\b(?!-)|^[{}]/i.test(line)) continue;

    const set = directionSet(line);
    if (set) {
      direction = set;
      continue;
    }

    const alias = line.match(/^state\s+"([^"]+)"\s+as\s+([A-Za-z0-9_.-]+)$/i);
    if (alias) {
      addState(alias[2], cleanLabel(alias[1]));
      continue;
    }

    const transition = line.match(
      /^(\[\*\]|[A-Za-z0-9_.-]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_.-]+)(?:\s*:\s*(.*))?$/,
    );
    if (transition) {
      edges.push({
        from: stateOf(transition[1], true),
        to: stateOf(transition[2], false),
        label: cleanLabel(transition[3] ?? ""),
        style: "solid",
        arrow: "end",
      });
      continue;
    }

    const described = line.match(/^([A-Za-z0-9_.-]+)\s*:\s*(.+)$/);
    if (described) {
      const known = nodes.get(described[1]);
      const text = cleanLabel(described[2]);
      if (known) known.label = `${known.label}\n${text}`;
      else addState(described[1], text);
    }
  }

  if (nodes.size === 0) return null;

  return { kind: "flowchart", direction, nodes, edges, subgraphs: [] };
}
