// The team's memory in the top bar, beside the agents' quotas and drawn as they are: its logo in
// a ring. Blue works, orange is slow, red cannot be asked; the ring turns while Postil connects
// to it and while memories load. A click opens its page in Settings.

import { el } from "./dom.js";
import { loadTime } from "./memory.js";
import { memoryState } from "./settings.js";
import { icon } from "./ui-icons.js";
import { ringSvg, setRingLeft } from "./usage-ring.js";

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

// Whether hippius-mem has a configuration: it was set up here, so it is worth connecting to
// before its check ends.
export function isConfigured(memory) {
  const kind = memory?.backend?.kind;

  return kind !== undefined && kind !== "unknown";
}

// What the ring shows, or null for none: `{ tone, isBusy, isUnknown, says }`, `tone` the name of
// a `tone-` class. `memory` is the `memory` of api/settings, `isOn` whether agents get team
// memory, `link` how connecting went (`memoryBar`), `load` the open file's load, and `wasShown`
// whether the ring shows now, which a new check does not take away.
export function memoryRing({ memory, isOn, link, load, wasShown }) {
  if (!memory) return null;

  const ring = { tone: "work", isBusy: false, isUnknown: false };
  const { kind, label } = memoryState(memory, isOn);
  const isChecking = memory.state === null;
  if (kind === "missing") {
    const problem = memory.state.problem?.trim();

    return { ...ring, tone: "fail", says: problem ? `${label}: ${problem}` : label };
  }

  // Not installed, or never set up: there is no memory to show.
  if (kind !== "installed" && !isChecking) return null;
  // The first check can take minutes: what was set up shows during it, and what answers.
  const isThere = isConfigured(memory) || link?.state === "ready";
  if (isChecking && !wasShown && !isThere) return null;

  if (load?.state === "failed") return { ...ring, tone: "fail", says: load.problem };

  if (load?.state === "loading") {
    const isSlow = load.waitedMs >= SLOW_LOAD_MS;
    const says = isSlow ? "loading memories, slow to answer" : "loading memories";

    return { ...ring, tone: isSlow ? "you" : "work", isBusy: true, says };
  }

  if (load?.state === "ready") {
    const { tookMs } = load;
    const tone = tookMs >= SLOW_LOAD_MS ? "you" : "work";

    return { ...ring, tone, says: foundWords(load) };
  }

  if (link?.state === "failed") return { ...ring, tone: "fail", says: link.problem };
  if (link?.state === "connecting") return { ...ring, isBusy: true, says: "connecting…" };
  if (link?.state === "ready") return { ...ring, says: "connected" };

  return { ...ring, isUnknown: isChecking, says: isChecking ? "checking…" : "ready" };
}

// `buttonEl` holds the ring. `setMemory(memory, isOn)` takes the settings' view of hippius-mem,
// `setLoad(load)` the open file's load, and `setLink(link)` how connecting to it goes:
// `{ state: "connecting" | "ready" }` or `{ state: "failed", problem }`. The newer of a load and a
// connection says how hippius-mem is. Connecting again while it answers shows only if it fails.
export function memoryBar({ buttonEl, openSettings }) {
  // Kept from one state to the next: a new one would start turning over again.
  const ringEl = el("span");
  const logo = icon("memory-hippius");
  logo.setAttribute("class", "agent-logo");
  ringEl.append(ringSvg(100), logo);
  buttonEl.replaceChildren(ringEl);

  const ui = { memory: null, isOn: false, link: null, load: null, loadBefore: null, key: "" };

  function draw() {
    const { memory, isOn, link, load } = ui;
    const ring = memoryRing({ memory, isOn, link, load, wasShown: !buttonEl.hidden });
    const key = JSON.stringify(ring);
    if (key === ui.key) return;

    ui.key = key;
    buttonEl.hidden = ring === null;
    if (!ring) return;

    const { tone, isBusy, isUnknown, says } = ring;
    const state = `${isBusy ? " is-busy" : ""}${isUnknown ? " is-unknown" : ""}`;
    ringEl.className = `quota-ring tone-${tone}${state}`;
    // A turning ring needs a gap to be seen turning.
    setRingLeft(ringEl, isUnknown ? 0 : isBusy ? 30 : 100);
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
      if (load?.state === "ready") ui.link = { state: "ready" };
      if (load?.state === "failed") ui.link = { state: "failed", problem: load.problem };
      draw();
    },
    setLink(link) {
      if (link.state === "connecting") {
        ui.loadBefore = ui.load;
        if (ui.link?.state === "ready") return;
      }

      if (link.state === "failed") {
        // A load that ended since is newer.
        if (ui.load?.state === "ready" && ui.load !== ui.loadBefore) return;

        if (ui.load?.state === "ready") ui.load = null;
      }

      ui.link = link;
      draw();
    },
  };
}
