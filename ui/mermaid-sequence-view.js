// Draws a sequence diagram as SVG.

import { appendCenteredText, arrowhead, drawing, svgEl } from "./mermaid-svg.js";
import { longest } from "./mermaid-text.js";

const PAD_X = 24;
const HEAD_TOP = 16;
const HEAD_HEIGHT = 34;
// The free room between two participants.
const GAP = 46;
// Where the frames start and end, a little outside the participants.
const FRAME_X = PAD_X - 10;
// How far a message to oneself loops out, and where its text starts after that.
const LOOP_WIDTH = 34;
const LOOP_TEXT_GAP = 6;

export function renderSequenceSvg(parsed) {
  const { columns, width: columnsWidth } = columnsOf(parsed.participants);
  const { placed, frames, bottom } = rowsOf(parsed.events);
  const footY = bottom + 10;
  const centerOf = (id) => columns.get(id).cx;

  // The text beside a loop may reach past the last participant.
  const width = placed
    .filter((event) => event.type === "message" && event.from === event.to)
    .map(({ to, lines }) => centerOf(to) + LOOP_WIDTH + LOOP_TEXT_GAP + longest(lines) * 6.8)
    .reduce((most, end) => Math.max(most, Math.ceil(end + PAD_X)), columnsWidth);

  const svg = drawing("Mermaid sequence diagram", {
    x: 0,
    y: 0,
    width,
    height: footY + HEAD_HEIGHT + 16,
  });
  const arrow = arrowhead();
  const defs = svgEl("defs");
  defs.append(arrow.marker);
  svg.append(defs);

  for (const frame of frames) svg.append(frameNode(frame, width));
  for (const column of columns.values()) svg.append(...participantNodes(column, footY));

  for (const event of placed) {
    if (event.type === "note") svg.append(noteNode(event, event.targets.map(centerOf), width));
    else if (event.from === event.to) appendSelfMessage(svg, event, centerOf(event.to), arrow.url);
    else appendMessage(svg, event, centerOf(event.from), centerOf(event.to), arrow.url);
  }

  return svg;
}

// The column of each participant by its id, `{ lines, width, cx }`, and the width of them all.
function columnsOf(participants) {
  const columns = new Map();
  let x = PAD_X;
  for (const { id, label } of participants) {
    const lines = label.split("\n");
    const chars = Math.max(4, longest(lines));
    const width = Math.max(88, Math.min(180, Math.ceil(chars * 7.4 + 24)));
    columns.set(id, { lines, width, cx: x + width / 2 });
    x += width + GAP;
  }

  return { columns, width: Math.max(200, x - GAP + PAD_X) };
}

// The events from top to bottom: the messages and notes with their `y` (`placed`), the frames
// with where they start and end, and where the last event ends.
function rowsOf(events) {
  const placed = [];
  const frames = [];
  const open = [];
  let y = HEAD_TOP + HEAD_HEIGHT + 28;

  for (const event of events) {
    switch (event.type) {
      case "frameStart":
        open.push({ kind: event.kind, label: event.label, top: y - 10, dividers: [] });
        y += 26;
        break;
      case "frameElse":
        open.at(-1)?.dividers.push({ y, label: event.label });
        y += 24;
        break;
      case "frameEnd":
        if (open.length > 0) {
          frames.push({ ...open.pop(), bottom: y + 4 });
          y += 16;
        }
        break;
      case "note": {
        const lines = event.text.split("\n");
        const height = Math.max(28, lines.length * 15 + 12);
        placed.push({ ...event, lines, y, height });
        y += height + 18;
        break;
      }
      default: {
        // A message, its text above its line.
        const lines = event.text.split("\n");
        y += lines.length * 14;
        placed.push({ ...event, lines, y });
        y += event.from === event.to ? 42 : 28;
      }
    }
  }

  // A frame never closed ends with the diagram.
  while (open.length > 0) frames.push({ ...open.pop(), bottom: y });

  return { placed, frames, bottom: y };
}

// A frame (loop, alt, opt) with a line where each of its other cases starts.
function frameNode({ kind, label, top, bottom, dividers }, width) {
  const right = width - FRAME_X;
  const title = (y, text) => svgEl("text", { x: PAD_X, y, class: "md-mermaid-sg-title" }, text);
  const group = svgEl("g", { class: "md-mermaid-subgraph" });
  group.append(
    svgEl("rect", {
      x: FRAME_X,
      y: top,
      width: right - FRAME_X,
      height: Math.max(30, bottom - top),
      rx: 6,
    }),
    title(top + 15, label ? `${kind} [${label}]` : kind),
  );
  for (const { y, label: other } of dividers) {
    group.append(
      svgEl("line", { x1: FRAME_X, y1: y, x2: right, y2: y, class: "md-mermaid-edge dotted" }),
    );
    if (other) group.append(title(y + 14, `[${other}]`));
  }

  return group;
}

// A participant: its line, and its box above and below it.
function participantNodes({ lines, width, cx }, footY) {
  const lifeline = svgEl("line", {
    x1: cx,
    y1: HEAD_TOP + HEAD_HEIGHT,
    x2: cx,
    y2: footY,
    class: "md-mermaid-lifeline",
  });
  const boxes = [HEAD_TOP, footY].map((y) => {
    const box = svgEl("g", { class: "md-mermaid-node shape-rect" });
    box.append(svgEl("rect", { x: cx - width / 2, y, width, height: HEAD_HEIGHT, rx: 6 }));
    appendCenteredText(box, lines, cx, y + HEAD_HEIGHT / 2, "md-mermaid-label", 14);

    return box;
  });

  return [lifeline, ...boxes];
}

// A note over the participants at `centers`, or beside them, kept inside the drawing.
function noteNode({ lines, place, y, height }, centers, drawingWidth) {
  const left = Math.min(...centers);
  const right = Math.max(...centers);
  const width = Math.max(right - left + 40, longest(lines) * 6.8 + 20);
  let x = (left + right) / 2 - width / 2;
  if (place === "left of") x = left - width - 12;
  else if (place === "right of") x = right + 12;
  x = Math.max(8, Math.min(drawingWidth - width - 8, x));

  const note = svgEl("g", { class: "md-mermaid-note" });
  note.append(svgEl("rect", { x, y, width, height, rx: 4 }));
  appendCenteredText(note, lines, x + width / 2, y + height / 2, "md-mermaid-edge-text", 14);

  return note;
}

const messageClass = (message) => `md-mermaid-edge${message.dashed ? " dotted" : ""}`;

// A message of the participant at `x` to itself: a loop beside its line.
function appendSelfMessage(svg, message, x, arrow) {
  const { y, lines } = message;
  const right = x + LOOP_WIDTH;
  const bottom = y + 22;
  svg.append(
    svgEl("path", {
      d: `M ${x} ${y} L ${right} ${y} L ${right} ${bottom} L ${x} ${bottom}`,
      class: messageClass(message),
      "marker-end": arrow,
    }),
  );

  // Its last line of text beside the loop, the others above it, in the room its row has.
  for (const [index, line] of lines.entries()) {
    const lineY = y + 15 - (lines.length - 1 - index) * 14;
    if (line) {
      const attrs = { x: right + LOOP_TEXT_GAP, y: lineY, class: "md-mermaid-edge-text" };
      svg.append(svgEl("text", attrs, line));
    }
  }
}

// A message from the participant at `from` to the one at `to`, which ends in an arrow or a cross.
function appendMessage(svg, message, from, to, arrow) {
  const { y } = message;
  const attrs = { x1: from, y1: y, x2: to, y2: y, class: messageClass(message) };
  if (!message.cross) attrs["marker-end"] = arrow;
  svg.append(svgEl("line", attrs));
  if (message.cross) {
    const d = `M ${to - 4} ${y - 4} L ${to + 4} ${y + 4} M ${to + 4} ${y - 4} L ${to - 4} ${y + 4}`;
    svg.append(svgEl("path", { d, class: "md-mermaid-edge" }));
  }

  if (message.text) {
    appendCenteredText(svg, message.lines, (from + to) / 2, y - 10, "md-mermaid-edge-text", 13);
  }
}
