// What a run's log shows of the checks its agent says it ran. Apart from the document, so
// `node --test` runs it.

import { EDITS } from "./run-fold.js";

// What a turn's checks show (docs/review-assist.md, "Evidence on the run"): each command the
// author's report (src/report.rs) says it ran, against the execute calls the log holds, then
// every other command the turn ran. Pure: `report` is the turn's report or null, `items` its
// folded items (`foldRun`).
//
// A row is `{command, claim, state, item}`: `claim` is what the author says came of it,
// "passed" or "failed", or null for a command it did not name; `item` is the execute call that
// is the evidence, or null. `state` is the log's, never the author's:
// - `failed`: the call failed, or exited non-zero whatever its status (Grok ends such a
//   command as completed). A failure an edit followed is still failed (owner, 2026-11-25).
// - `unfinished`: the call had not ended when the turn did.
// - `stale`: it passed, and an edit, delete or move ended after it.
// - `passed`: it passed, and no such edit ended after it.
// - `not-seen`: no call ran the command the author names.
// A claim is matched by the last execute call whose command equals it once trimmed and with
// its spaces collapsed, and without a command kept (the agent gave none), by its title
// alone or in backticks. Nothing looser: a claim shown as seen must have been run as said.
export function evidence(report, items) {
  const calls = items.filter((item) => item.type === "tool");
  const runs = calls.filter((call) => call.tool === "execute");
  const lastEdit = Math.max(
    -1,
    ...calls
      .filter((call) => EDITS.has(call.tool) && call.status === "completed")
      .map((edit) => edit.endedAt ?? -1),
  );
  const stateOf = (run) => {
    if (run.status === "failed" || (run.exit ?? 0) !== 0) return "failed";
    if (run.status !== "completed" || run.endedAt === null) return "unfinished";
    return lastEdit > run.endedAt ? "stale" : "passed";
  };

  // The forms of each run's command a claim may match, made once: `evidence` runs on every
  // redraw of the dialog and the card.
  const forms = runs.map((run) =>
    run.command === null || run.command === undefined
      ? [spaced(run.title), spaced(run.title).replace(/^`(.*)`$/, "$1")]
      : [spaced(run.command)],
  );
  const claimed = new Set();
  const rows = (report?.checks ?? []).map((check) => {
    const wanted = spaced(check.command);
    const same = runs.filter((_, i) => forms[i].includes(wanted));
    for (const run of same) claimed.add(run);
    const item = same.at(-1) ?? null;
    const state = item ? stateOf(item) : "not-seen";

    return { command: check.command, claim: check.result, state, item };
  });
  for (const run of runs) {
    if (claimed.has(run)) continue;
    rows.push({ command: run.command ?? run.title, claim: null, state: stateOf(run), item: run });
  }

  return rows;
}

const spaced = (text) => text.trim().replace(/\s+/g, " ");

// The evidence states from worst to best, as the run's card ranks them (owner, 2026-11-25).
const WORST_FIRST = ["failed", "not-seen", "stale", "unfinished", "passed"];

// The mark a card shows for each evidence state (the worst of a turn's claimed checks), and
// its tooltip.
export const CHECK_MARKS = {
  failed: "×",
  "not-seen": "?",
  stale: "~",
  unfinished: "…",
  passed: "✓",
};

export const CHECK_TITLES = {
  failed: "A check the agent claims failed in the log",
  "not-seen": "A check the agent claims is not in the log",
  stale: "A check passed, then a file was edited after it",
  unfinished: "A check the agent claims had not ended",
  passed: "Every check the agent claims passed in the log",
};

// What a Checks row says of each evidence state. "An edit after it" rather than "stale": a
// formatter run as a command also changes files, unseen, so the row claims only what the log
// shows.
export const CHECK_WORDS = {
  passed: "passed",
  failed: "failed",
  stale: "passed, an edit after it",
  unfinished: "unfinished",
  "not-seen": "not found in the log",
};

// The worst state among the checks the author claimed, or null when it claimed none: the
// card shows the evidence for what the report says, not for every command the agent tried.
export function worstEvidence(rows) {
  const claimed = rows.filter((row) => row.claim !== null).map((row) => row.state);
  return WORST_FIRST.find((state) => claimed.includes(state)) ?? null;
}
