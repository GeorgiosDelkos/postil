// The thread from a note's card to its lines: a filament of light that draws itself across the
// gap between the tray and the code while the pointer or the keyboard is on the card, with one
// spark that runs along it, then rests. It shows only then, so an idle window draws nothing.

import { svgEl } from "./diagram-svg.js";

// How far down a card the thread leaves it, at the height of the card's first line of words.
const CARD_INSET = 18;

// The thread lands this far after the end of the longest of its lines, whose text ends
// `TEXT_PAD` before the right edge of its box (`.ln .c` in ui/app.css), and never nearer to
// the pane's left edge than `LEAST_RUN`.
const LANDING = 12;
const TEXT_PAD = 24;
const LEAST_RUN = 120;

// The strands of one thread, back to front, and how far each bends from the core's curve.
const STRANDS = [
  ["thread-aura", 0],
  ["thread-glow", 0],
  ["thread-wisp", -9],
  ["thread-wisp", 11],
  ["thread-core", 0],
];

// How long the spark's dash is, and how long it runs.
const SPARK = 26;
const SPARK_MS = 620;

// The most lines of one note that light up: a note on a whole long file lights what is drawn.
const MOST_LINES = 400;

// A blur that is not cut at the box of a path, which is flat where the thread runs level.
function blur(id, deviation) {
  const filter = svgEl("filter", "", {
    id,
    filterUnits: "userSpaceOnUse",
    x: -200,
    y: -200,
    width: 6000,
    height: 4000,
  });
  filter.append(svgEl("feGaussianBlur", "", { stdDeviation: deviation }));

  return filter;
}

// `codeEl` scrolls the code, whose rows are `.ln[data-line]`, 0-based, their text in `.c`.
export function noteThread({ codeEl }) {
  const svg = svgEl("svg", "note-thread", { "aria-hidden": "true" });
  const ink = svgEl("linearGradient", "", {
    id: "note-thread-ink",
    gradientUnits: "userSpaceOnUse",
  });
  ink.append(
    svgEl("stop", "thread-ink-end", { offset: 0 }),
    svgEl("stop", "thread-ink-middle", { offset: 0.5 }),
    svgEl("stop", "thread-ink-end", { offset: 1 }),
  );
  const defs = svgEl("defs");
  defs.append(
    blur("note-thread-far", 9),
    blur("note-thread-near", 3),
    blur("note-thread-fine", 0.9),
    ink,
  );
  const strands = STRANDS.map(([name, bend]) => ({ path: svgEl("path", name), bend }));
  const spark = svgEl("path", "thread-spark");
  const halo = svgEl("circle", "thread-halo", { r: 7 });
  const knot = svgEl("circle", "thread-knot", { r: 2.2 });
  svg.append(defs, ...strands.map(({ path }) => path), spark, halo, knot);
  document.body.append(svg);

  // What the thread joins: `{ node, first, last }`, the card and its lines, or null.
  let shown = null;
  let running = null;

  function unlight() {
    for (const lit of codeEl.querySelectorAll(".ln.threaded")) lit.classList.remove("threaded");
  }

  function clear() {
    running?.cancel();
    running = null;
    svg.classList.remove("is-on");
    unlight();
  }

  // The rows of the note's lines that the code has drawn now.
  function rowsOf({ first, last }) {
    const rows = [];
    for (let line = first; line <= Math.min(last, first + MOST_LINES); line += 1) {
      const row = codeEl.querySelector(`.ln[data-line="${line}"]`);
      if (row) rows.push(row);
    }

    return rows;
  }

  // Draws the thread where the card and its lines are now; `fresh` when it has just been asked
  // for, and so draws itself and sends its spark.
  function draw(fresh) {
    const rows = rowsOf(shown);
    const pane = codeEl.getBoundingClientRect();
    const card = (shown.node.querySelector(".note") ?? shown.node).getBoundingClientRect();
    const top = rows[0]?.getBoundingClientRect().top;
    const bottom = rows.at(-1)?.getBoundingClientRect().bottom;
    const middle = (top + bottom) / 2;
    // Lines scrolled out of the pane, or not drawn, have nothing to be joined to, and a card
    // taken off the page nothing to be joined from.
    if (!shown.node.isConnected || rows.length === 0 || middle < pane.top || middle > pane.bottom) {
      clear();

      return;
    }

    const ends = rows.map((row) => row.querySelector(".c").getBoundingClientRect().right);
    const landing = Math.max(...ends) - TEXT_PAD + LANDING;
    const x2 = Math.min(Math.max(landing, pane.left + LEAST_RUN), pane.right - 2);
    const [x1, y1, y2] = [card.left, card.top + CARD_INSET, middle];
    const half = (x1 + x2) / 2;
    const curve = (bend) => `M${x1} ${y1} C${half} ${y1 + bend} ${half} ${y2 - bend} ${x2} ${y2}`;
    const still = !fresh || matchMedia("(prefers-reduced-motion: reduce)").matches;

    unlight();
    for (const row of rows) row.classList.add("threaded");
    ink.setAttribute("x1", x1);
    ink.setAttribute("x2", x2);
    for (const dot of [halo, knot]) {
      dot.setAttribute("cx", x2);
      dot.setAttribute("cy", y2);
    }

    if (!still) svg.classList.remove("is-on");
    for (const { path, bend } of strands) {
      path.setAttribute("d", curve(bend));
      const length = path.getTotalLength();
      path.style.strokeDasharray = length;
      path.style.strokeDashoffset = still ? 0 : length;
    }
    spark.setAttribute("d", curve(0));
    if (still) {
      svg.classList.add("is-on");

      return;
    }

    // The strands were laid out undrawn: with the class they draw themselves.
    void svg.getBoundingClientRect();
    svg.classList.add("is-on");
    for (const { path } of strands) path.style.strokeDashoffset = 0;

    const length = spark.getTotalLength();
    spark.style.strokeDasharray = `${SPARK} ${length}`;
    running?.cancel();
    running = spark.animate(
      [
        { strokeDashoffset: SPARK, opacity: 0 },
        { opacity: 1, offset: 0.15 },
        { opacity: 1, offset: 0.8 },
        { strokeDashoffset: -length, opacity: 0 },
      ],
      { duration: SPARK_MS, delay: 160, easing: "cubic-bezier(0.4, 0, 0.2, 1)" },
    );
  }

  return {
    // Joins the card `node` to lines `first` to `last`, 0-based.
    show(node, first, last) {
      if (shown?.node === node) return;

      shown?.node.classList.remove("threaded");
      shown = { node, first, last };
      node.classList.add("threaded");
      draw(true);
    },
    hide() {
      if (!shown) return;

      shown.node.classList.remove("threaded");
      shown = null;
      clear();
    },
    // The code scrolled or changed size: the thread goes with its two ends, at once.
    follow() {
      if (shown) draw(false);
    },
  };
}
