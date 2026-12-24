// Diffs by line: a file's text before and after, as lines kept, removed and added. Apart from the
// document, so `node --test` runs them.

// Lines added and removed by the diffs among `output`, a tool call's output or any list of
// parts, or `null` when it has none. Each diff part is counted once: a run's entries keep their
// objects from fetch to fetch, so streaming frames do not count every finished edit again,
// whatever list the parts come in (status.js, `fileStats`, makes a new one per call).
const countedDiffs = new WeakMap();

export function diffStats(output) {
  let stats = null;
  for (const part of output) {
    if (part.type !== "diff") continue;

    let counted = countedDiffs.get(part);
    if (!counted) {
      counted = { added: 0, removed: 0 };
      for (const line of partLines(part)) {
        if (line.kind === "add") counted.added += 1;
        else if (line.kind === "del") counted.removed += 1;
      }
      countedDiffs.set(part, counted);
    }

    stats ??= { added: 0, removed: 0 };
    stats.added += counted.added;
    stats.removed += counted.removed;
  }
  return stats;
}

// A diff part's lines, computed once per part: a run's entries keep their objects from fetch
// to fetch, and the panel asks again on every update.
const computed = new WeakMap();

export function partLines(part) {
  let lines = computed.get(part);
  if (!lines) {
    lines = diffLines(part.oldText ?? "", part.newText);
    computed.set(part, lines);
  }
  return lines;
}

// The most edits diffLines looks for before it gives up and counts every line as changed.
// Its time grows with the lines times the edits, so this bounds it to a few million steps
// for files of thousands of lines; an agent's edit changes far fewer lines. Arbitrary.
export const MAX_EDITS = 1000;

// A line diff of two texts: each line `same`, `del` or `add`, in order, with the removed
// lines of a change before the added ones. Myers' O((N+M)D) algorithm ("An O(ND) Difference
// Algorithm and Its Variations", 1986), keeping each round's frontier for the walk back, so
// a small change in a large file is cheap where a table of every line pair was not.
export function diffLines(oldText, newText) {
  const before = splitLines(oldText);
  const after = splitLines(newText);
  const n = before.length;
  const m = after.length;
  const offset = n + m + 1;
  const reach = new Int32Array(2 * offset + 1);

  // trace[d] is the frontier before round d, over diagonals -d-1..d+1.
  const trace = [];
  for (let d = 0; d <= Math.min(n + m, MAX_EDITS); d += 1) {
    trace.push(reach.slice(offset - d - 1, offset + d + 2));
    for (let k = -d; k <= d; k += 2) {
      const down = k === -d || (k !== d && reach[offset + k - 1] < reach[offset + k + 1]);
      let x = down ? reach[offset + k + 1] : reach[offset + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && before[x] === after[y]) {
        x += 1;
        y += 1;
      }

      reach[offset + k] = x;
      if (x >= n && y >= m) return walkBack(trace, before, after);
    }
  }

  return [
    ...before.map((text) => ({ kind: "del", text })),
    ...after.map((text) => ({ kind: "add", text })),
  ];
}

// The edit script, from the frontiers diffLines kept, read from the end back to the start.
function walkBack(trace, before, after) {
  const lines = [];
  let x = before.length;
  let y = after.length;
  for (let d = trace.length - 1; d >= 0; d -= 1) {
    const frontier = trace[d];
    const at = (k) => frontier[k + d + 1];
    const k = x - y;
    const down = k === -d || (k !== d && at(k - 1) < at(k + 1));
    const previousK = down ? k + 1 : k - 1;
    const previousX = at(previousK);
    const previousY = previousX - previousK;
    while (x > previousX && y > previousY) {
      x -= 1;
      y -= 1;
      lines.push({ kind: "same", text: before[x] });
    }

    if (d > 0) {
      if (down) {
        y -= 1;
        lines.push({ kind: "add", text: after[y] });
      } else {
        x -= 1;
        lines.push({ kind: "del", text: before[x] });
      }
    }
  }

  return lines.reverse();
}

function splitLines(text) {
  if (text === "") return [];

  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();

  return lines;
}
