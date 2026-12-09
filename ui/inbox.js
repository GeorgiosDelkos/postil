// The rail's inbox: this project's runs and pipelines in three groups, as Herdr's sidebar lists
// its agents. Needs you holds what waits on the engineer (a Plan Gate, a permission, a
// question), Working what is under way, and Done the latest of the rest. A row opens its run or
// pipeline in Runs. In Code the file list has the rail, and a line at its foot sums the inbox.

import { el, keepFocus } from "./dom.js";
import { statusLine } from "./run.js";
import { isPipelineActive, pipelineStatusLabel } from "./runs-overview.js";

// How many finished runs and pipelines Done lists; the rest are in Runs.
export const DONE_SHOWN = 6;

/**
 * Sorts `pipelines` and `threads` (runs-overview.js, `collectRunThreads`) into the inbox's
 * three groups. Returns `{ needsYou, working, done }`, each a list of
 * `{ kind: "pipeline" | "run", id, title, sub, tone }`, in the order given. `done` holds the
 * newest `DONE_SHOWN` of both kinds, or all of them with `everything` (in Runs, where the
 * inbox is the list); `doneCount` is how many there were. A run that could not be read is
 * listed under Done with why.
 */
export function groupInbox({ pipelines = [], threads = [], everything = false }) {
  const needsYou = [];
  const working = [];
  const done = [];
  for (const pipeline of pipelines) {
    const item = {
      kind: "pipeline",
      id: pipeline.id,
      title: pipeline.title,
      sub: `${pipeline.kind === "pullRequest" ? "PR" : "Issue"} #${pipeline.number}`,
    };
    if (pipeline.status === "awaitingGate") {
      needsYou.push({ ...item, tone: "attention", sub: `${item.sub} · Plan Gate` });
    } else if (isPipelineActive(pipeline)) {
      working.push({ ...item, tone: "live", sub: `${item.sub} · Working` });
    } else {
      const sub = `${item.sub} · ${pipelineStatusLabel(pipeline.status)}`;
      done.push({ ...item, tone: "done", sub });
    }
  }
  for (const thread of threads) {
    if (!thread.root) {
      if (thread.problem) {
        done.push({
          kind: "run",
          id: thread.id,
          title: thread.id,
          sub: "Could not be read",
          tone: "done",
        });
      }
      continue;
    }
    const item = {
      kind: "run",
      id: thread.id,
      title: runTitle(thread.root),
      sub: `${thread.root.agent} · ${statusLine(thread.latest ?? thread.root).text}`,
    };
    if (thread.needsAttention) needsYou.push({ ...item, tone: "attention" });
    else if (thread.live) working.push({ ...item, tone: "live" });
    else done.push({ ...item, tone: "done" });
  }
  // A pipeline's id is its first run's, and run ids count up, so the higher one started later.
  done.sort((a, b) => runNumber(b.id) - runNumber(a.id));
  const shown = everything ? done : done.slice(0, DONE_SHOWN);
  return { needsYou, working, done: shown, doneCount: done.length };
}

// The number in a run id (`R12` is 12); 0 for any other id, which then keeps its place.
function runNumber(id) {
  const number = Number(/^R(\d+)$/.exec(id)?.[1]);
  return Number.isFinite(number) ? number : 0;
}

// A run's title: the first line of what it was asked, else its notes, else its id.
export function runTitle(root) {
  const line = root.prompt?.trim().split("\n")[0]?.trim();
  if (line) return line;
  if (root.notes?.length) return root.notes.join(" · ");
  return root.id;
}

// The line at the rail's foot in Code: what needs the engineer and what is under way.
export function inboxSummary({ needsYou, working }) {
  const parts = [];
  if (needsYou.length) parts.push(`${needsYou.length} need${needsYou.length === 1 ? "s" : ""} you`);
  if (working.length) parts.push(`${working.length} working`);
  return parts.join(" · ");
}

/**
 * Draws the inbox in `listEl` and its summary in `summaryEl`. `data()` gives
 * `{ pipelines, threads, selected, everything }`: `selected` the `{ kind, id }` Runs shows,
 * `everything` true while Runs shows, which filters what is given. `open({ kind, id })` opens
 * one in Runs; `showInbox()` shows the inbox in place of the file list. Returns `{ render }`.
 */
export function inboxView({ listEl, summaryEl, data, open, showInbox }) {
  let lastDigest = null;
  // The summary hides once the inbox shows, so the focus moves to the inbox's first row.
  summaryEl.addEventListener("click", () => {
    showInbox();
    (listEl.querySelector(".inbox-row") ?? listEl).focus();
  });

  function row(item, selected) {
    const isSelected = selected?.kind === item.kind && selected?.id === item.id;
    const btn = el("button", `inbox-row tone-${item.tone}${isSelected ? " selected" : ""}`);
    if (isSelected) btn.setAttribute("aria-current", "true");
    btn.type = "button";
    btn.dataset.kind = item.kind;
    btn.dataset.id = item.id;
    // Drawn again (on opening it, or as its run moves on), it keeps the focus it had.
    btn.dataset.focusKey = `inbox:${item.kind}:${item.id}`;
    btn.title = item.title;
    const initial = Array.from(item.title)[0] ?? "";
    const mark = el("span", "inbox-mark", item.kind === "pipeline" ? "PR" : initial);
    if (item.kind === "pipeline" && item.sub.startsWith("Issue")) mark.textContent = "#";
    const text = el("span", "inbox-text");
    text.append(el("span", "inbox-title", item.title), el("span", "inbox-sub", item.sub));
    btn.append(mark, text);
    if (item.tone !== "done") btn.append(el("span", `inbox-dot tone-${item.tone}`));
    btn.addEventListener("click", () => open({ kind: item.kind, id: item.id }));
    return btn;
  }

  function group(name, items, selected, tone, count = items.length) {
    const head = el("div", `inbox-group${tone ? ` tone-${tone}` : ""}`);
    head.append(el("span", "", name), el("span", "", String(count)));
    return [head, ...items.map((item) => row(item, selected))];
  }

  function render() {
    const given = data();
    const groups = groupInbox(given);
    const { selected = null, everything = false } = given;
    const digest = JSON.stringify([groups, selected, everything]);
    if (digest === lastDigest) return;
    lastDigest = digest;
    const { needsYou, working, done, doneCount } = groups;
    const nodes = [];
    if (needsYou.length) nodes.push(...group("Needs you", needsYou, selected, "attention"));
    if (working.length) nodes.push(...group("Working", working, selected));
    if (done.length) nodes.push(...group("Done", done, selected, null, doneCount));
    if (!nodes.length) {
      const text = everything
        ? "Nothing matches this filter."
        : "No runs yet. Write a note and send it to an agent.";
      nodes.push(el("div", "inbox-empty", text));
    }
    keepFocus(listEl, () => listEl.replaceChildren(...nodes));
    const summary = inboxSummary(groups);
    summaryEl.hidden = !summary;
    summaryEl.textContent = summary;
    summaryEl.classList.toggle("tone-attention", needsYou.length > 0);
  }

  render();
  return { render };
}
