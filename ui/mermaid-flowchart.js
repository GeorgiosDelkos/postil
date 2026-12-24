// Reads Mermaid flowcharts and state diagrams, both as one graph of nodes and edges.

import { cleanLabel } from "./mermaid-text.js";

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

export function parseFlowchart(lines, direction) {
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

export function parseStateDiagram(lines) {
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
