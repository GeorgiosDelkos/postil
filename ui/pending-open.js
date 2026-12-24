// What to do once another project is open: the page reloads into it, so what the Hub asked for
// waits in `sessionStorage`, with the repository it is for (`repoPath`).

import { sameRepoPath } from "./hub.js";

// The view to show, `{ repoPath, view }`, and the pipeline or thread to show, `{ repoPath,
// pipelineId, runId, threadId }`.
export const PENDING_VIEW = "postil.hub.pendingView";
export const PENDING_PIPELINE = "postil:pendingPipeline";

export function keepPending(key, pending) {
  sessionStorage.setItem(key, JSON.stringify(pending));
}

export function dropPending(key) {
  sessionStorage.removeItem(key);
}

// Drops what waits for the project at `path`, which is not to open after all.
export function dropPendingFor(path) {
  for (const key of [PENDING_PIPELINE, PENDING_VIEW]) {
    let pending = null;
    try {
      pending = JSON.parse(sessionStorage.getItem(key));
    } catch {
      // Not JSON: kept, and checked against the project as it opens.
    }
    if (sameRepoPath(pending?.repoPath, path)) dropPending(key);
  }
}

// Takes what waits, or null: it is asked for once. Throws when it is not JSON.
export function takePending(key) {
  const raw = sessionStorage.getItem(key);
  dropPending(key);

  return JSON.parse(raw);
}
