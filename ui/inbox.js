// The rail's inbox: this project's runs and pipelines in three groups, as Herdr's sidebar lists
// its agents. Needs you holds what waits on the engineer (a Plan Gate, a permission, a
// question), Working what is under way, and Done the latest of the rest. A row opens its run or
// pipeline in Runs. In Code the file list has the rail, and a line at its foot sums the inbox.

import { el } from "./dom.js";
import { statusLine } from "./run.js";
import { isPipelineActive } from "./runs-overview.js";

// How many finished runs and pipelines Done lists; the rest are in Runs.
export const DONE_SHOWN = 6;

/**
 * Sorts `pipelines` and `threads` (runs-overview.js, `collectRunThreads`) into the inbox's
 * three groups. Returns `{ needsYou, working, done }`, each a list of
 * `{ kind: "pipeline" | "run", id, title, sub, tone }`, newest first as given. `done` keeps
 * at most `DONE_SHOWN`; `doneCount` is how many there were.
 */
export function groupInbox({ pipelines = [], threads = [] }) {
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
      done.push({ ...item, tone: "done", sub: `${item.sub} · ${pipelineWord(pipeline.status)}` });
    }
  }
  for (const thread of threads) {
    if (!thread.root) continue;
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
  return { needsYou, working, done: done.slice(0, DONE_SHOWN), doneCount: done.length };
}

function pipelineWord(status) {
  return { completed: "Completed", failed: "Failed", stopped: "Stopped" }[status] ?? status;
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
 * `{ pipelines, threads }`; `open({ kind, id })` opens one in Runs; `showInbox()` shows the
 * inbox in place of the file list. Returns `{ render }`.
 */
export function inboxView({ listEl, summaryEl, data, open, showInbox }) {
  let lastDigest = null;
  summaryEl.addEventListener("click", showInbox);

  function row(item) {
    const btn = el("button", `inbox-row tone-${item.tone}`);
    btn.type = "button";
    btn.dataset.kind = item.kind;
    btn.dataset.id = item.id;
    btn.title = item.title;
    const mark = el("span", "inbox-mark", item.kind === "pipeline" ? "PR" : item.title[0]);
    if (item.kind === "pipeline" && item.sub.startsWith("Issue")) mark.textContent = "#";
    const text = el("span", "inbox-text");
    text.append(el("span", "inbox-title", item.title), el("span", "inbox-sub", item.sub));
    btn.append(mark, text);
    if (item.tone !== "done") btn.append(el("span", `inbox-dot tone-${item.tone}`));
    btn.addEventListener("click", () => open({ kind: item.kind, id: item.id }));
    return btn;
  }

  function group(name, items, tone, count = items.length) {
    const head = el("div", `inbox-group${tone ? ` tone-${tone}` : ""}`);
    head.append(el("span", "", name), el("span", "", String(count)));
    return [head, ...items.map(row)];
  }

  function render() {
    const groups = groupInbox(data());
    const digest = JSON.stringify(groups);
    if (digest === lastDigest) return;
    lastDigest = digest;
    const { needsYou, working, done, doneCount } = groups;
    const nodes = [];
    if (needsYou.length) nodes.push(...group("Needs you", needsYou, "attention"));
    if (working.length) nodes.push(...group("Working", working));
    if (done.length) nodes.push(...group("Done", done, null, doneCount));
    if (!nodes.length) {
      nodes.push(el("div", "inbox-empty", "No runs yet. Write a note and send it to an agent."));
    }
    listEl.replaceChildren(...nodes);
    const summary = inboxSummary(groups);
    summaryEl.hidden = !summary;
    summaryEl.textContent = summary;
    summaryEl.classList.toggle("tone-attention", needsYou.length > 0);
  }

  return { render };
}
