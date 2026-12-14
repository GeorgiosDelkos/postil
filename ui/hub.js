// Pure logic for the multi-repo Agentic Developer Hub (filtering, priority grouping, lane
// summaries, and hippius-mem backend labels), tested directly with `node --test`.

export const PRIORITY_META = {
  P0: { id: "P0", label: "P0 · Critical", tone: "attention" },
  P1: { id: "P1", label: "P1 · High", tone: "note" },
  P2: { id: "P2", label: "P2 · Medium", tone: "accent" },
  P3: { id: "P3", label: "P3 · Low", tone: "muted" },
};

export const LANES = ["easy", "middle", "hard", "custom"];

// The backend's default sync interval (10 minutes, `syncIntervalSecs` in settings). The Rust
// scheduler syncs; the page only names the interval in the Sync button's tooltip, and uses this
// until the settings have loaded.
export const AUTO_SYNC_INTERVAL_MS = 600_000;

// Parses a comma-separated labels input into a deduplicated list of trimmed label names.
export function parseIssueLabels(raw) {
  if (!raw || typeof raw !== "string") return [];
  const seen = new Set();
  const labels = [];
  for (const part of raw.split(",")) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    labels.push(trimmed);
  }
  return labels;
}

// Counts items by work kind ("issue" vs "pullRequest") for the Hub kind tabs.
export function countItemsByKind(items) {
  let issue = 0;
  let pullRequest = 0;
  for (const item of items ?? []) {
    if (item.kind === "pullRequest") pullRequest += 1;
    else if (item.kind === "issue") issue += 1;
  }
  return { issue, pullRequest };
}

// Filters Hub items by kind ("all" | "issue" | "pullRequest"), priority ("all" | "P0".."P3"),
// and a case-insensitive search query over title, repo name, number, and labels.
export function filterHubItems(items, { kind = "all", priority = "all", query = "" } = {}) {
  const needle = query.trim().toLowerCase();
  return items.filter((item) => {
    if (kind !== "all" && item.kind !== kind) return false;
    if (priority !== "all" && item.priority !== priority) return false;
    if (!needle) return true;
    const hay = [
      item.repoName,
      `#${item.number}`,
      item.title,
      item.priorityReason,
      ...(item.labels ?? []),
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(needle);
  });
}

// Groups already-sorted items into ordered priority sections, omitting empty buckets.
export function groupByPriority(items) {
  const order = ["P0", "P1", "P2", "P3"];
  const map = new Map(order.map((p) => [p, []]));
  for (const item of items) {
    const bucket = map.get(item.priority) ?? map.get("P2");
    bucket.push(item);
  }
  return order
    .map((priority) => ({
      priority,
      ...PRIORITY_META[priority],
      items: map.get(priority),
    }))
    .filter((group) => group.items.length > 0);
}

// Concise description of what each lane runs for an issue or pull request.
export function laneSummary(lane, kind) {
  if (lane === "custom") {
    return "Customized stage roster · pick agent & model per stage";
  }
  if (kind === "pullRequest") {
    if (lane === "easy") return "1 Fast/Standard reviewer · no extra verification pass";
    if (lane === "middle") return "Primary reviewer + independent second-opinion verifier";
    return "Architecture context + 2 Frontier audits + synthesis judge";
  }
  if (lane === "easy") return "1 agent implements directly · no review stage";
  if (lane === "middle") return "Implementer + independent peer reviewer + judge";
  return "2 Frontier models plan & judge + impl + 2 reviews + final judge";
}

// Human-readable label for a lane chip.
export function laneLabel(lane) {
  if (lane === "easy") return "Easy";
  if (lane === "hard") return "Hard";
  if (lane === "custom") return "Custom";
  return "Middle";
}

// Returns a new stage list with stage `index` updated to `{ agent, model }` and cross-model
// `diverse` flags recomputed against the preceding stage.
export function applyStageOverride(stages, index, { agent, model }) {
  const next = stages.map((st, idx) => {
    if (idx !== index) return { ...st };
    const nextAgent = agent ?? st.agent;
    const nextModel =
      agent !== undefined && agent !== st.agent
        ? (model ?? null)
        : model === undefined
          ? st.model
          : model;
    return { ...st, agent: nextAgent, model: nextModel || null };
  });
  for (let idx = 1; idx < next.length; idx += 1) {
    const prev = next[idx - 1];
    next[idx].diverse = next[idx].agent !== prev.agent || next[idx].model !== prev.model;
  }
  return next;
}

// Summarizes hippius-mem storage backend status for the Hub sidebar and Settings.
export function memoryBackendSummary(memoryView) {
  const state = memoryView?.state;
  const backend = memoryView?.backend;
  if (!state) {
    return { kind: "unchecked", storage: "unknown", title: "hippius-mem", detail: "Checking…" };
  }
  if (state.kind === "missing") {
    return {
      kind: "absent",
      storage: "unknown",
      title: "hippius-mem",
      detail: "Not installed on PATH",
    };
  }
  if (state.kind === "unconfigured") {
    const failed = Boolean(state.problem);
    return {
      kind: failed ? "missing" : "unchecked",
      storage: "unknown",
      title: "hippius-mem",
      detail: failed ? "Doctor check failed" : "Not configured yet",
    };
  }
  if (backend?.kind === "s3") {
    const where = backend.bucket ? `Remote S3 · ${backend.bucket}` : "Remote S3 (paid)";
    return { kind: "installed", storage: "s3", title: "hippius-mem", detail: where };
  }
  if (backend?.kind === "local") {
    return {
      kind: "installed",
      storage: "local",
      title: "hippius-mem",
      detail: "Local trial vault",
    };
  }
  return { kind: "installed", storage: "unknown", title: "hippius-mem", detail: "Ready" };
}

// Formats a Unix timestamp (seconds) or ISO date string as a compact relative age.
export function formatAge(value, nowMs = Date.now()) {
  if (!value) return "";
  const ms = typeof value === "number" ? value * 1000 : Date.parse(value);
  if (Number.isNaN(ms)) return "";
  const secs = Math.max(0, Math.floor((nowMs - ms) / 1000));
  if (secs < 60) return "just now";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 48) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

// Stable unique key for an item in the Hub priority queue.
export function itemKey(item) {
  return `${item.repoPath}::${item.kind}::${item.number}`;
}

/**
 * `hub` with each pull request in `marked` (item key to the time, in seconds, it was marked
 * ready on this page) still drawn ready: a load that started before the sync that reads it
 * back serves the snapshot from before. A mark goes once a snapshot has the item ready, or
 * once its repository was synced after the mark, whatever that sync read: turned back into a
 * draft on GitHub since, it is a draft again here, and Mark ready comes back. An item a
 * snapshot leaves out keeps its mark until then. Returns `hub` itself when nothing is marked.
 */
export function keepMarkedReady(hub, marked) {
  if (marked.size === 0 || !hub?.items) return hub;
  const syncedAt = new Map((hub.repos ?? []).map((repo) => [repo.path, repo.lastSynced ?? 0]));
  const syncedSince = (key, item) =>
    (syncedAt.get(item?.repoPath ?? repoPathOf(key)) ?? 0) > marked.get(key);
  const items = hub.items.map((it) => {
    const key = itemKey(it);
    if (!marked.has(key)) return it;
    if (!it.isDraft || syncedSince(key, it)) {
      marked.delete(key);
      return it;
    }
    return { ...it, isDraft: false };
  });
  for (const key of marked.keys()) {
    if (syncedSince(key, null)) marked.delete(key);
  }
  return { ...hub, items };
}

// The repository path of an item key (`itemKey`): what is before its last two fields.
function repoPathOf(key) {
  return key.split("::").slice(0, -2).join("::");
}

// The Hub's resizable pane: the inspector, right of the queue, which takes the rest. The
// repositories are chips in the queue's header. Kept pure here so `node --test` tests them
// alongside `ui/panes.js`.
export const HUB_PANE_DEFAULTS = { inspector: 520 };
export const HUB_PANE_LIMITS = { inspector: [320, 1280] };
export const HUB_QUEUE_MIN = 480;
// The one gap between the queue and the inspector, where the divider sits.
export const HUB_DIVIDER_GAP = 10;

const clamp = (value, [min, max]) => Math.min(Math.max(value, min), max);
const within = (value, min, max) => Math.max(Math.min(value, max), min);

// Fits the inspector into `shellWidth` px while keeping at least `HUB_QUEUE_MIN` px for the
// queue: the inspector gives way, down to its least width.
export function fitHubPanes(layout, shellWidth, limits = HUB_PANE_LIMITS) {
  let inspector = clamp(layout.inspector, limits.inspector);
  if (!Number.isFinite(shellWidth) || shellWidth <= 0) return { inspector };
  const room = shellWidth - HUB_QUEUE_MIN - HUB_DIVIDER_GAP;
  inspector = Math.max(limits.inspector[0], Math.min(inspector, room));
  return { inspector };
}

function movedHubPane(layout, value, shellWidth, limits = HUB_PANE_LIMITS) {
  const room = shellWidth - HUB_QUEUE_MIN - HUB_DIVIDER_GAP;
  const max = Math.min(limits.inspector[1], room);
  return { ...layout, inspector: within(Math.round(value), limits.inspector[0], max) };
}

// The Hub layout when the inspector's divider is dragged to `relX` (pointer X relative to
// `.hub-shell`'s left edge) inside a shell `shellWidth` px wide.
export function dragHubPane(layout, relX, shellWidth, limits = HUB_PANE_LIMITS) {
  return movedHubPane(layout, shellWidth - relX - HUB_DIVIDER_GAP / 2, shellWidth, limits);
}

// Moves the focused divider by `delta` px (ArrowRight positive, which narrows the inspector).
export function stepHubPane(layout, delta, shellWidth, limits = HUB_PANE_LIMITS) {
  const drawn = fitHubPanes(layout, shellWidth, limits);
  return movedHubPane(layout, drawn.inspector - delta, shellWidth, limits);
}

// Resets the inspector to its default width (double-click on its divider).
export function resetHubPane(layout, defaults = HUB_PANE_DEFAULTS) {
  return { ...layout, inspector: defaults.inspector };
}

// Pure Workbench lane selection state machine (`chosenLane`, `baseLane`, `laneCustomized`,
// `baseLaneCustomized`, `customStages`, `prMode`), kept here so `node --test` tests every
// transition directly.
export function initialLaneState(recommendedLane) {
  return {
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
    laneCustomized: false,
    baseLaneCustomized: false,
    customStages: null,
    prMode: "review",
  };
}

export function selectLaneOption(state, candidate, recommendedLane, previewStages = null) {
  if (candidate === "custom") {
    const customStages =
      state.customStages ?? (previewStages ? previewStages.map((st) => ({ ...st })) : null);
    const baseLane =
      state.chosenLane !== "custom"
        ? (state.chosenLane ?? recommendedLane)
        : (state.baseLane ?? recommendedLane);
    return {
      ...state,
      chosenLane: "custom",
      baseLane,
      laneCustomized: true,
      customStages,
    };
  }
  return {
    ...state,
    chosenLane: candidate,
    baseLane: candidate,
    laneCustomized: true,
    baseLaneCustomized: true,
    customStages: null,
  };
}

export function editCustomStage(state, currentStages, index, patch, recommendedLane) {
  const baseLane =
    state.chosenLane !== "custom"
      ? (state.chosenLane ?? recommendedLane ?? "middle")
      : (state.baseLane ?? recommendedLane ?? "middle");
  return {
    ...state,
    chosenLane: "custom",
    baseLane,
    laneCustomized: true,
    customStages: applyStageOverride(currentStages, index, patch),
  };
}

// Follows an updated backend `recommendedLane` (e.g. after background AI evaluation completes)
// ONLY when the engineer has not manually picked a lane or customized stages.
export function syncRecommendedLane(state, recommendedLane) {
  if (state.laneCustomized || state.customStages !== null) return state;
  if (state.chosenLane === recommendedLane && state.baseLane === recommendedLane) return state;
  return {
    ...state,
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
  };
}

// Adopts a refreshed recommendation after an explicit Re-evaluate click while keeping `prMode`.
export function reEvaluatedLaneState(state, recommendedLane) {
  return {
    ...state,
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
    laneCustomized: false,
    baseLaneCustomized: false,
    customStages: null,
  };
}

export function resetCustomLane(state, recommendedLane) {
  const target = state.baseLane ?? recommendedLane;
  const keepLocked = Boolean(state.baseLaneCustomized) || target !== recommendedLane;
  return {
    ...state,
    chosenLane: target,
    baseLane: target,
    laneCustomized: keepLocked,
    baseLaneCustomized: keepLocked,
    customStages: null,
  };
}

export function switchPrMode(state, nextMode, recommendedLane) {
  if (state.prMode === nextMode) return state;
  const exitingCustom = state.chosenLane === "custom";
  const nextLane = exitingCustom ? (state.baseLane ?? recommendedLane) : state.chosenLane;
  const nextBase = exitingCustom ? nextLane : (state.baseLane ?? recommendedLane);
  const keepLocked = exitingCustom
    ? Boolean(state.baseLaneCustomized) || nextLane !== recommendedLane
    : Boolean(state.laneCustomized);
  return {
    ...state,
    prMode: nextMode,
    chosenLane: nextLane,
    baseLane: nextBase,
    customStages: null,
    laneCustomized: keepLocked,
    baseLaneCustomized: exitingCustom ? keepLocked : Boolean(state.baseLaneCustomized),
  };
}
