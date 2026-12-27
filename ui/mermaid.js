// The Mermaid diagrams of a Markdown text: mermaid-flowchart.js and mermaid-sequence.js read
// them, and the two *-view.js files draw them as SVG, node by node and never from text read as
// markup. dagre (dagre.js) lays out the flowcharts and state diagrams.

import { loadDagre } from "./dagre.js";
import { el, plainButton, seenCode } from "./dom.js";
import { directionNamed, parseFlowchart, parseStateDiagram } from "./mermaid-flowchart.js";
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

  const [first, ...rest] = lines;
  const flowchart = first.match(/^(?:flowchart|graph)(?:\s+(TB|TD|BT|RL|LR))?\b/i);
  if (flowchart) {
    // The diagram may start on the same line: `graph LR; A-->B`.
    const after = first.slice(flowchart[0].length).match(/^\s*;(.*)$/)?.[1] ?? "";

    return parseFlowchart([after, ...rest], directionNamed(flowchart[1] ?? "TB"));
  }
  if (/^sequenceDiagram\b/i.test(first)) return parseSequence(rest);
  if (/^stateDiagram(?:-v2)?\b/i.test(first)) return parseStateDiagram(rest);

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
  const pre = seenCode("pre", "run-code", source);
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

  const loaded = globalThis.window?.dagre;
  draw(loaded);
  // A flowchart is drawn at once with the simple layout, and again once dagre is loaded.
  if (parsed.kind !== "sequence" && !loaded) {
    void loadDagre().then((dagre) => {
      if (dagre && stage.isConnected) draw(dagre);
    });
  }

  wrap.append(bar, stage, pre);

  return wrap;
}
