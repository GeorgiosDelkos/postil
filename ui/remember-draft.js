// The run that drafts a team memory from a note, as the Remember dialog follows it.

import { errorText } from "./dom.js";
import { MEMORY_POLL_MS } from "./memory.js";
import { isLive } from "./run.js";

const DRAFT_TIMEOUT_MS = 5 * 60_000;

// How many asks come MEMORY_POLL_MS apart; those after them come SLOW_POLL_MS apart.
const QUICK_POLLS = 20;
const SLOW_POLL_MS = 1000;

// Asks for a draft from note `note`: `{ kind: "run", run, fallback }`, `{ kind: "fallback", body }`
// when there is no thread to draft in, or `{ kind: "error", error }`.
export async function startDraft(note) {
  try {
    const response = await fetch("api/memory/draft", {
      method: "POST",
      body: JSON.stringify({ note }),
    });

    return response.ok ? await response.json() : { kind: "error", error: await response.text() };
  } catch (error) {
    return { kind: "error", error: String(error) };
  }
}

// Stops draft run `run` as Stop would. Nothing waits for the answer: a run already over
// refuses, and that is the end asked for.
export function stopRun(run) {
  fetch("api/run/cancel", { method: "POST", body: JSON.stringify({ run }) }).catch(() => {});
}

// Follows draft run `run`, but not while the window is hidden, until its view holds the draft:
// `onDraft` gets it, `{ state: "ready", summary, body }`, or `{ state: "failed", problem }`.
// Returns what stops following.
export function followDraft(run, onDraft) {
  const startedAt = Date.now();
  let total = 0;
  let polls = 0;
  let timer = null;
  let inFlight = false;
  let stopped = false;

  function stop() {
    stopped = true;
    clearTimeout(timer);
    document.removeEventListener?.("visibilitychange", onVisible);
  }

  function onVisible() {
    if (timer === null && !inFlight) void ask();
  }

  function end(draft) {
    stop();
    onDraft(draft);
  }

  // Ends for a reason the run did not give itself, no answer in time or one that could not be
  // read: it may still be working, and nothing follows it from here on, so it is stopped rather
  // than left holding a place among the live runs.
  function giveUp(problem) {
    stopRun(run);
    end({ state: "failed", problem });
  }

  async function ask() {
    timer = null;
    if (document.hidden) return;

    inFlight = true;
    let view;
    try {
      const response = await fetch(`api/run?id=${encodeURIComponent(run)}&after=${total}`);
      if (!response.ok) throw new Error(await response.text());

      view = await response.json();
    } catch (error) {
      if (!stopped) giveUp(errorText(error));

      return;
    } finally {
      inFlight = false;
    }

    if (stopped) return;
    if (view.draft) return end(view.draft);

    if (view.status && !isLive(view)) {
      const problem = view.problem || "draft run ended without a draft";

      return end({ state: "failed", problem });
    }

    if (Date.now() - startedAt >= DRAFT_TIMEOUT_MS) return giveUp("timed out waiting for a draft");

    total = view.total;
    polls += 1;
    if (!document.hidden) {
      timer = setTimeout(ask, polls > QUICK_POLLS ? SLOW_POLL_MS : MEMORY_POLL_MS);
    }
  }

  document.addEventListener?.("visibilitychange", onVisible);
  void ask();

  return stop;
}
