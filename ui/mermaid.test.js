import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

import { longest } from "./mermaid-text.js";
import { parseMermaid, renderMermaidSvg } from "./mermaid.js";

const dagre = runInNewContext(
  `${readFileSync(new URL("vendor/dagre.min.js", import.meta.url), "utf8")};dagre`,
  { structuredClone },
);

function makeFakeDocument() {
  const makeNode = (tag) => ({
    tag,
    attrs: {},
    children: [],
    textContent: "",
    setAttribute(k, v) {
      this.attrs[k] = v;
    },
    append(...items) {
      this.children.push(...items);
    },
  });
  return {
    createElementNS(_ns, tag) {
      return makeNode(tag);
    },
  };
}

test("a label's length counts the names of its hidden characters, as it is drawn", () => {
  assert.equal(longest(["ab", "a\u202eb"]), "a[U+202E]b".length);
});

test("dagre lays a flowchart out, and not the simple layout it falls back to", () => {
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const parsed = parseMermaid("flowchart TD\n  A --> B\n  A --> C");
    const laidOut = renderMermaidSvg(parsed, dagre).attrs.viewBox;
    const simple = renderMermaidSvg(parsed).attrs.viewBox;
    assert.notEqual(laidOut, simple);
  } finally {
    globalThis.document = previous;
  }
});

test("parseMermaid parses flowchart nodes, shapes, edges, labels, chains, and subgraphs", () => {
  const ir = parseMermaid(`
    flowchart LR
      %% comment ignored
      subgraph Backend [API Layer]
        A["Client<br/>App"] -->|HTTP| B(Gateway)
        B --> C{Auth?}
      end
      C -- yes --> D[(Database)]
      C -. no .-> E([Reject])
      D & E ==> F((Done))
  `);
  assert.equal(ir.kind, "flowchart");
  assert.equal(ir.direction, "LR");
  assert.equal(ir.nodes.get("A").label, "Client\nApp");
  assert.equal(ir.nodes.get("B").shape, "round");
  assert.equal(ir.nodes.get("C").shape, "diamond");
  assert.equal(ir.nodes.get("D").shape, "cylinder");
  assert.equal(ir.nodes.get("E").shape, "stadium");
  assert.equal(ir.nodes.get("F").shape, "circle");
  assert.equal(ir.subgraphs.length, 1);
  assert.equal(ir.subgraphs[0].title, "API Layer");
  assert.ok(ir.subgraphs[0].nodes.has("A"));
  assert.equal(ir.edges.length, 6);
  assert.equal(ir.edges[0].label, "HTTP");
  assert.equal(ir.edges[2].label, "yes");
  assert.equal(ir.edges[3].style, "dotted");
  assert.equal(ir.edges[4].style, "thick");
});

test("parseMermaid parses sequenceDiagram with participants, messages, notes, and frames", () => {
  const ir = parseMermaid(`
    sequenceDiagram
      actor U as User
      participant S as Server
      U->>+S: POST /run
      Note over U,S: Streaming response
      alt ok
        S-->>-U: 200 OK
      else error
        S--xU: 500
      end
  `);
  assert.equal(ir.kind, "sequence");
  assert.equal(ir.participants.length, 2);
  assert.equal(ir.participants[0].label, "User");
  assert.equal(ir.participants[0].actor, true);
  assert.equal(ir.events.filter((e) => e.type === "message").length, 3);
  assert.equal(ir.events.filter((e) => e.type === "note").length, 1);
  assert.equal(ir.events.filter((e) => e.type === "frameStart").length, 1);
});

test("parseMermaid parses stateDiagram-v2 with start/end markers", () => {
  const ir = parseMermaid(`
    stateDiagram-v2
      direction LR
      [*] --> Idle
      Idle --> Running : start
      Running --> [*] : done
  `);
  assert.equal(ir.kind, "flowchart");
  assert.equal(ir.direction, "LR");
  assert.equal(ir.edges.length, 3);
  assert.equal(ir.nodes.get("__start_1").shape, "dot");
  assert.equal(ir.nodes.get("__end_1").shape, "endDot");
});

test("parseMermaid handles spaceless arrows and arrows inside quoted labels", () => {
  const ir = parseMermaid(`
    flowchart LR
      A["x --> y"]-->|ok|B[End]
      B-.->C
  `);
  assert.equal(ir.kind, "flowchart");
  assert.equal(ir.nodes.get("A").label, "x --> y");
  assert.equal(ir.nodes.get("B").label, "End");
  assert.equal(ir.edges.length, 2);
  assert.equal(ir.edges[0].label, "ok");
  assert.equal(ir.edges[1].style, "dotted");
});

test("a long run of blanks and a large flowchart are read and drawn in time", () => {
  // Each took seconds: a run of blanks read again from each of its blanks, and dagre laying
  // out a graph of hundreds of nodes.
  let started = performance.now();
  parseMermaid(`flowchart LR\n  A${" ".repeat(40_000)}B`);
  assert.ok(performance.now() - started < 1000, `parsed in ${performance.now() - started} ms`);

  // The first blank of a run still starts a connector, however long the run.
  const spaced = parseMermaid(`flowchart LR\n  A${" ".repeat(400)}-->${" ".repeat(400)}B`);
  assert.deepEqual([...spaced.nodes.keys()], ["A", "B"]);
  assert.equal(spaced.edges.length, 1);

  const lines = ["flowchart TD"];
  for (let i = 0; i < 600; i += 1) {
    lines.push(`  N${i} --> N${i + 1}`);
    if (i % 3 === 0 && i > 2) lines.push(`  N${i} --> N${Math.floor(i / 2)}`);
  }

  const large = parseMermaid(lines.join("\n"));
  assert.ok(large.nodes.size > 600);
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    started = performance.now();
    assert.ok(renderMermaidSvg(large, dagre));
    assert.ok(performance.now() - started < 1000, `drawn in ${performance.now() - started} ms`);
  } finally {
    globalThis.document = previous;
  }
});

test("parseMermaid returns null for unsupported or empty diagrams", () => {
  assert.equal(parseMermaid(""), null);
  assert.equal(parseMermaid('pie title Pets\n  "Dogs" : 386'), null);
});

test("renderMermaidSvg builds SVG elements for flowchart (with dagre) and sequence diagrams", () => {
  const prevDoc = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const flow = parseMermaid("flowchart TD\n  A[Start] --> B{Check}\n  B -->|ok| C[Done]");
    const flowSvg = renderMermaidSvg(flow, dagre);
    assert.equal(flowSvg.tag, "svg");
    assert.ok(flowSvg.attrs.viewBox);
    assert.ok(flowSvg.children.length > 3);

    const seq = parseMermaid("sequenceDiagram\n  A->>B: ping\n  B-->>A: pong\n  A->>A: log");
    const seqSvg = renderMermaidSvg(seq);
    assert.equal(seqSvg.tag, "svg");
    assert.ok(seqSvg.attrs.viewBox);
    assert.ok(seqSvg.children.length > 4);
  } finally {
    globalThis.document = prevDoc;
  }
});

test("parseMermaid reads names that start with a keyword as names, not keywords", () => {
  const sequence = parseMermaid(`
    sequenceDiagram
      Parser->>DB: query
      Android->>Server: hi
      Options->>Altered: x
      loop every second
        Parser->>DB: poll
      end
  `);
  assert.equal(sequence.events.filter((e) => e.type === "message").length, 4);
  assert.equal(sequence.events.filter((e) => e.type === "frameStart").length, 1);
  assert.equal(sequence.events.filter((e) => e.type === "frameElse").length, 0);
  assert.deepEqual(
    sequence.participants.map((p) => p.id),
    ["Parser", "DB", "Android", "Server", "Options", "Altered"],
  );

  const state = parseMermaid(`
    stateDiagram-v2
      Notify --> Sent
      Classify --> Route
      StyleCheck --> Done
      note right of Sent
        Retry: after 5s
      end note
      note left of Route : one line
  `);
  assert.deepEqual([...state.nodes.keys()].sort(), [
    "Classify",
    "Done",
    "Notify",
    "Route",
    "Sent",
    "StyleCheck",
  ]);

  const flow = parseMermaid(`
    flowchart LR
      click-handler --> api
      class A important
  `);
  assert.ok(flow.nodes.has("click-handler"));
  assert.equal(flow.edges.length, 1);
});

test("a line of many unclosed labeled links is read in linear time", () => {
  // Each ` -- ` once had its label read to the end of the line: 2.4 s for this one.
  const source = `flowchart TD\nA${" -- x".repeat(32000)}\n`;
  const started = performance.now();
  parseMermaid(source);
  const took = performance.now() - started;
  assert.ok(took < 1000, `${took} ms`);

  // A label of a few hundred characters is still one.
  const label = "y".repeat(400);
  const parsed = parseMermaid(`flowchart TD\nA -- ${label} --> B\n`);
  assert.equal(parsed.edges[0].label, label);
});

test("a long run of blanks inside a labeled link is read in time", () => {
  // Each took seconds: the blanks were shared out between the label and those around it in
  // every way there is.
  const blanks = " ".repeat(20_000);
  const started = Date.now();
  for (const half of ["--", "-.", "=="]) {
    parseMermaid(`graph TB\nA ${half}${blanks}x`);
    parseMermaid(`graph TB\nA ${half} x${blanks}y`);
  }

  const [edge] = parseMermaid(`graph TB\nA --${blanks}yes${blanks}--> B`).edges;
  assert.ok(Date.now() - started < 2_000, "the time grows as the line does");
  assert.deepEqual([edge.from, edge.to, edge.label], ["A", "B", "yes"]);
});

test("a labeled link keeps its label whatever blanks and signs are in it", () => {
  const edgeOf = (line) => {
    const [{ from, to, label, style, arrow }] = parseMermaid(`graph TB\n${line}`).edges;

    return [from, to, label, style, arrow].join("|");
  };

  assert.equal(edgeOf("A -- y --> B"), "A|B|y|solid|end");
  assert.equal(edgeOf("A --  two  words  --- B"), "A|B|two  words|solid|none");
  assert.equal(edgeOf("A -- -1 --> B"), "A|B|-1|solid|end");
  assert.equal(edgeOf("A -. maybe .-> B"), "A|B|maybe|dotted|end");
  assert.equal(edgeOf("A == surely ==> B"), "A|B|surely|thick|end");
  // A label of one character ends at the first arrow too.
  const chain = parseMermaid("graph TB\nA -- y --- B --> C");
  assert.deepEqual([...chain.nodes.keys()], ["A", "B", "C"]);
  assert.deepEqual(
    chain.edges.map(({ label }) => label),
    ["y", ""],
  );
  // With no label between its halves, it is a link all the same.
  assert.equal(edgeOf("A -- --> B"), "A|B||solid|end");
  assert.equal(edgeOf("A -.   .-> B"), "A|B||dotted|end");
  assert.equal(edgeOf("A ==   ==> B"), "A|B||thick|end");
});

test("a note's long run of blanks and a label of many lines are read and drawn", () => {
  // The note's line took seconds: its blanks were read again from each of them.
  const started = performance.now();
  parseMermaid(`sequenceDiagram\nA->>B: hi\nNote over A${" ".repeat(200_000)}!`);

  // And when the blanks come before the name, where the pattern's blanks and the names'
  // could each take them.
  parseMermaid(`sequenceDiagram\nA->>B: hi\nNote over${" ".repeat(200_000)}A`);
  const took = performance.now() - started;
  assert.ok(took < 1000, `${took} ms`);
  const noted = parseMermaid("sequenceDiagram\nNote over A , B : both\nA->>B: hi");
  assert.deepEqual(noted.events[0].targets, ["A", "B"]);
  assert.equal(noted.events[0].text, "both");

  // More lines than a call takes arguments: measuring them once threw a RangeError.
  const tall = parseMermaid(
    `flowchart TD\nA["${"x<br>".repeat(200_000)}"] -->|${"y<br>".repeat(200_000)}| B`,
  );
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    assert.ok(renderMermaidSvg(tall, dagre));
  } finally {
    globalThis.document = previous;
  }
});

test("reserved Object.prototype node ids lay out without polluting Object.prototype", () => {
  const parsed = parseMermaid(`
    flowchart TD
      pollutedProp --> __proto__
      pollutedProp --> __proto__
      constructor --> toString
      __proto__ --> valueOf
  `);
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const svg = renderMermaidSvg(parsed, dagre);
    assert.ok(svg);
    assert.equal({}.pollutedProp, undefined);
    assert.deepEqual(Object.keys(Object.prototype), []);
  } finally {
    globalThis.document = previous;
  }
});

test("longer arrows, crosses and circles are read as links, spaced or not", () => {
  const edgeOf = (line) => {
    const { edges } = parseMermaid(`graph TB\n${line}`);

    return edges.map((edge) => [edge.from, edge.to, edge.label, edge.style, edge.arrow].join("|"));
  };

  for (const arrow of ["--->", "----->", "-->>"]) {
    assert.deepEqual(edgeOf(`A${arrow}B`), ["A|B||solid|end"], arrow);
    assert.deepEqual(edgeOf(`A ${arrow}|yes| B`), ["A|B|yes|solid|end"], arrow);
    assert.deepEqual(edgeOf(`A -- yes ${arrow} B`), ["A|B|yes|solid|end"], arrow);
  }

  assert.deepEqual(edgeOf("A -..-> B"), ["A|B||dotted|end"]);
  assert.deepEqual(edgeOf("A ===> B"), ["A|B||thick|end"]);
  assert.deepEqual(edgeOf("A <---> B"), ["A|B||solid|both"]);
  for (const line of ["A --x B", "A--xB", "A --o B", "A ---x B", "A x--x B", "A ----- B"]) {
    assert.deepEqual(edgeOf(line), ["A|B||solid|none"], line);
  }

  // A name that starts or ends in an x or an o stays whole.
  assert.deepEqual(edgeOf("Box--x B"), ["Box|B||solid|none"]);
  assert.deepEqual(edgeOf("A---ok"), ["A|ok||solid|none"]);
});

test("a flowchart may start on the line that names it", () => {
  const { direction, nodes, edges } = parseMermaid("graph LR; A-->B; B-->C\nC-->D");
  assert.equal(direction, "LR");
  assert.deepEqual([...nodes.keys()], ["A", "B", "C", "D"]);
  assert.equal(edges.length, 3);
  assert.equal(parseMermaid("graph; A-->B").edges.length, 1);
});

test("a long run of blanks before no & is read in time", () => {
  const started = performance.now();
  parseMermaid(`graph TB\nA[x${" ".repeat(100_000)}y] & C --> B`);
  const took = performance.now() - started;
  assert.ok(took < 1000, `${took} ms`);
  assert.equal(parseMermaid("graph TB\nA  &  B --> C & D").edges.length, 4);
});

test("an edge to or from a subgraph joins its frame, and makes no node", () => {
  const parsed = parseMermaid(`
    flowchart TB
      start --> one
      subgraph one [The first]
        a --> b
      end
      subgraph two
        c
      end
      one --> two
  `);
  assert.deepEqual([...parsed.nodes.keys()], ["start", "a", "b", "c"]);
  const [one, two] = parsed.subgraphs;
  assert.deepEqual(
    parsed.edges.map(({ from, to, fromGroup, toGroup }) => [from, to, fromGroup, toGroup]),
    [
      ["start", "a", undefined, one],
      ["a", "b", undefined, undefined],
      ["b", "c", one, two],
    ],
  );

  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const { children } = renderMermaidSvg(parsed, dagre);
    const frames = children
      .filter(({ attrs }) => attrs.class === "md-mermaid-subgraph")
      .map((group) => group.children[0].attrs)
      .map(({ y, height }) => ({ top: Number(y), bottom: Number(y) + Number(height) }));
    const ends = children
      .filter(({ tag }) => tag === "path")
      .map(({ attrs }) => attrs.d.match(/-?[\d.]+/g).map(Number))
      .map((at) => ({ top: at[1], bottom: at.at(-1) }));
    const near = (got, wanted) => assert.ok(Math.abs(got - wanted) < 0.01, `${got}, ${wanted}`);
    near(ends[0].bottom, frames[0].top);
    near(ends[2].top, frames[0].bottom);
    near(ends[2].bottom, frames[1].top);
  } finally {
    globalThis.document = previous;
  }

  // One that holds a node of its own name, or nothing, leaves the node.
  const own = parseMermaid("graph TB\nsubgraph API\nAPI --> DB\nend\nx --> API");
  assert.deepEqual([...own.nodes.keys()], ["API", "DB", "x"]);
  const empty = parseMermaid("graph TB\nsubgraph API\nend\nx --> API");
  assert.deepEqual([...empty.nodes.keys()], ["x", "API"]);
});

test("a message to oneself keeps its line breaks", () => {
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const { children } = renderMermaidSvg(parseMermaid("sequenceDiagram\nA->>A: first<br/>second"));
    const lines = children.filter(({ attrs }) => attrs.class === "md-mermaid-edge-text");
    assert.deepEqual(
      lines.map((line) => line.textContent),
      ["first", "second"],
    );
    assert.equal(Number(lines[1].attrs.y) - Number(lines[0].attrs.y), 14);
  } finally {
    globalThis.document = previous;
  }
});

test("an & inside a node's label does not part the node", () => {
  const labels = {
    'A["R & D"]': "R & D",
    "A[R & D]": "R & D",
    "A(R & D)": "R & D",
    "A{R & D}": "R & D",
    "A([R & D])": "R & D",
    "A>R & D]": "R & D",
    'A["R ] & D"]': "R ] & D",
  };
  for (const [node, label] of Object.entries(labels)) {
    const { nodes, edges } = parseMermaid(`graph TB\n${node} & C --> B & ${node}`);
    assert.deepEqual([...nodes.keys()], ["A", "C", "B"], node);
    assert.equal(nodes.get("A").label, label);
    assert.equal(edges.length, 4);
  }

  const started = performance.now();
  parseMermaid(`graph TB\nA${" ".repeat(100_000)}x & C${" & D".repeat(20_000)} --> B`);
  const took = performance.now() - started;
  assert.ok(took < 1000, `${took} ms`);
});

test("the text of the last participant's message to itself is inside the drawing", () => {
  const previous = globalThis.document;
  globalThis.document = makeFakeDocument();
  try {
    const said = "a message far longer than the column";
    const drawn = (text) => renderMermaidSvg(parseMermaid(`sequenceDiagram\nA->>B: hi\n${text}`));
    const svg = drawn(`B->>B: ${said}<br>short`);
    const text = svg.children.find(({ textContent }) => textContent === said);
    assert.ok(Number(svg.attrs.width) > Number(text.attrs.x) + said.length * 6.5);

    // One with room for its text is as wide as its columns.
    assert.equal(drawn("A->>A: ok").attrs.width, drawn("B->>A: ok").attrs.width);
  } finally {
    globalThis.document = previous;
  }
});

// The nodes and edges of a flowchart of `lines`, in short.
function graphOf(lines) {
  const { nodes, edges } = parseMermaid(`graph TB\n${lines}`);

  return {
    labels: [...nodes.values()].map(({ id, label }) => `${id}=${label}`),
    edges: edges.map(({ from, to, label }) => [from, label, to].filter(Boolean).join(" ")),
  };
}

test("a > inside a label with no quotes is its text", () => {
  for (const [line, labels, edges] of [
    ["A[first<br>second] --> B", ["A=first\nsecond", "B=B"], ["A B"]],
    ["A --> B[one<br>two] --> C", ["A=A", "B=one\ntwo", "C=C"], ["A B", "B C"]],
    ["A[Vec<String>] --> B --> C", ["A=Vec<String>", "B=B", "C=C"], ["A B", "B C"]],
    ["A{n>5} -->|yes| B", ["A=n>5", "B=B"], ["A yes B"]],
    ["A--> B[x>=3]-->C", ["A=A", "B=x>=3", "C=C"], ["A B", "B C"]],
    ["A -- first<br>second --> B", ["A=A", "B=B"], ["A B"]],
    ["A -- a>b --> C[d]", ["A=A", "C=d"], ["A C"]],
    ["A>x --> C", ["A=A", "C=C"], ["A C"]],
    // Right after a node's name it opens the label.
    ["A>a --> b] --> B", ["A=a --> b", "B=B"], ["A B"]],
  ]) {
    assert.deepEqual(graphOf(line), { labels, edges }, line);
  }
});

test("an x or an o that a link or an & follows is a node", () => {
  assert.deepEqual(graphOf("A---x --> B").edges, ["A x", "x B"]);
  assert.deepEqual(graphOf("A---o & C").edges, ["A o", "A C"]);
  assert.deepEqual(graphOf("foo-.-o --> B").edges, ["foo o", "o B"]);
  assert.deepEqual(graphOf("A--x--> B").edges, ["A--x B"]);
  assert.deepEqual(graphOf("A ---x B").edges, ["A B"]);
});

test("a subgraph joined to itself, or to what it holds, stays a node of its own", () => {
  const inside = "subgraph S\nA-->B\nend\n";
  assert.deepEqual(graphOf(`${inside}A-->S`).edges, ["A B", "A S"]);
  assert.deepEqual(graphOf(`${inside}S-->S`).edges, ["A B", "S S"]);
  assert.deepEqual(graphOf(`${inside}S-->B`).edges, ["A B", "S B"]);

  // Two that share a node have no room between them either.
  const shared = graphOf(`${inside}subgraph T\nB-->C\nend\nS-->T`);
  assert.deepEqual(shared.edges, ["A B", "B C", "S T"]);
});
