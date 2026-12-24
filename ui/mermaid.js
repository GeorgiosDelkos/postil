// Pure-JS Mermaid diagram parser and DOM-safe SVG renderer for Markdown code blocks.
// Builds SVG nodes via `createElementNS` (never `innerHTML`) and reuses Postil's vendored
// `dagre` (ui/vendor/dagre.min.js) for flowchart and state diagram layout.

import { loadDagre } from "./dagre.js";
import { el, plainButton } from "./dom.js";
import { parseFlowchart, parseStateDiagram } from "./mermaid-flowchart.js";
import { renderFlowchartSvg } from "./mermaid-flowchart-view.js";
import { parseSequence } from "./mermaid-sequence.js";
import { renderSequenceSvg } from "./mermaid-sequence-view.js";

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

// Renders a parsed Mermaid IR to an SVG DOM element using `createElementNS`.
export function renderMermaidSvg(parsed, dagre = null) {
  if (!parsed) return null;
  if (parsed.kind === "sequence") return renderSequenceSvg(parsed);
  return renderFlowchartSvg(parsed, dagre);
}

// Builds a `.md-mermaid` container with Diagram/Source toggle for `fillMarkdown`.
// Returns `null` if `source` is not a supported Mermaid diagram (caller falls back to code).
export function renderMermaidBlock(source) {
  const parsed = parseMermaid(source);
  if (!parsed) return null;

  const wrap = el("div", "md-mermaid");
  const bar = el("div", "md-mermaid-bar");
  bar.append(el("span", "md-mermaid-badge", "mermaid"));
  const toggle = plainButton("md-mermaid-toggle", "Source");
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
