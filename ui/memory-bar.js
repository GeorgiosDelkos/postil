// The team's memory in the top bar, beside the agents' quotas and drawn as they are: its logo in
// a ring, and how long the open file's memories took to load. Green works, orange is slow, red
// cannot be asked; the ring turns while memories load. A click opens its page in Settings.

import { el } from "./dom.js";
import { loadTime } from "./memory.js";
import { memoryState } from "./settings.js";
import { icon } from "./ui-icons.js";
import { ringSvg } from "./usage-ring.js";

const NAME = "hippius-mem";

// A load this long is slow. Arbitrary: a warm recall takes well under a second, and a first one
// near 20 s, while hippius-mem starts and syncs (src/memory.rs, `FIRST_CALL_TIMEOUT`).
export const SLOW_LOAD_MS = 2000;

// A load is shown as under way only from here, so a quick one does not flicker.
const SHOW_LOADING_MS = 100;

// Whether `load` (memory-marks.js, `fileMemories`) has run long enough to say so.
export function showsLoading(load) {
  return load?.state === "loading" && (load.waitedMs === null || load.waitedMs >= SHOW_LOADING_MS);
}

function foundWords({ path, count, tookMs }) {
  const memories = count === 0 ? "no memories" : `${count} ${count === 1 ? "memory" : "memories"}`;
  const file = path.split("/").at(-1);
  if (tookMs === null) return `${memories} for ${file}`;

  const slow = tookMs >= SLOW_LOAD_MS ? ", slow" : "";

  return `${memories} for ${file}, loaded in ${loadTime(tookMs)}${slow}`;
}

// What the ring shows, or null for none: `{ tone, isBusy, isUnknown, text, says }`, `tone` the
// name of a `tone-` class and `text` what stands beside the ring. `memory` is the `memory` of
// api/settings, `isOn` whether agents get team memory, `load` the open file's load, and
// `wasShown` whether the ring shows now, which a new check does not take away.
export function memoryRing({ memory, isOn, load, wasShown }) {
  if (!memory) return null;

  const ring = { tone: "work", isBusy: false, isUnknown: false, text: "" };
  const { kind, label } = memoryState(memory, isOn);
  const isChecking = memory.state === null;
  if (kind === "missing") {
    const problem = memory.state.problem?.trim();

    return { ...ring, tone: "fail", says: problem ? `${label}: ${problem}` : label };
  }

  // Not installed, or never set up: there is no memory to show.
  if (kind !== "installed" && !isChecking) return null;
  // The first check can take minutes, and hippius-mem may answer before it ends.
  if (isChecking && !wasShown && load?.state !== "ready") return null;

  if (load?.state === "failed") return { ...ring, tone: "fail", says: load.problem };

  if (load?.state === "loading") {
    const isSlow = load.waitedMs >= SLOW_LOAD_MS;
    const says = isSlow ? "loading memories, slow to answer" : "loading memories";

    return { ...ring, tone: isSlow ? "you" : "work", isBusy: true, text: "loading…", says };
  }

  if (load?.state === "ready") {
    const { tookMs } = load;
    const tone = tookMs >= SLOW_LOAD_MS ? "you" : "work";
    const text = tookMs === null ? "" : loadTime(tookMs);

    return { ...ring, tone, text, says: foundWords(load) };
  }

  return { ...ring, isUnknown: isChecking, says: isChecking ? "checking…" : "ready" };
}

// `buttonEl` holds the ring. `setMemory(memory, isOn)` takes the settings' view of hippius-mem,
// and `setLoad(load)` the open file's load.
export function memoryBar({ buttonEl, openSettings }) {
  const ui = { memory: null, isOn: false, load: null, key: "" };

  function draw() {
    const { memory, isOn, load } = ui;
    const ring = memoryRing({ memory, isOn, load, wasShown: !buttonEl.hidden });
    const key = JSON.stringify(ring);
    if (key === ui.key) return;

    ui.key = key;
    buttonEl.hidden = ring === null;
    if (!ring) return;

    const { tone, isBusy, isUnknown, text, says } = ring;
    const state = `${isBusy ? " is-busy" : ""}${isUnknown ? " is-unknown" : ""}`;
    const ringEl = el("span", `quota-ring tone-${tone}${state}`);
    const logo = icon("memory-hippius");
    logo.setAttribute("class", "agent-logo");
    // A turning ring needs a gap to be seen turning.
    ringEl.append(ringSvg(isUnknown ? 0 : isBusy ? 30 : 100), logo);
    buttonEl.replaceChildren(ringEl);
    if (text) buttonEl.append(el("span", "memory-strip-time", text));
    // hippius-mem's own errors name it already.
    buttonEl.title = says.startsWith(NAME) ? says : `${NAME} · ${says}`;
    buttonEl.setAttribute("aria-label", `Team memory. ${buttonEl.title}`);
  }

  buttonEl.addEventListener("click", () => openSettings());

  return {
    setMemory(memory, isOn) {
      ui.memory = memory ?? null;
      ui.isOn = isOn;
      draw();
    },
    setLoad(load) {
      // Until it is worth showing, the ring stands as the last load left it.
      if (load?.state === "loading" && !showsLoading(load)) return;

      ui.load = load;
      draw();
    },
  };
}
