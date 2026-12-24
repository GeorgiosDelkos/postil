// What a note's run did with it, in the note's dialog (note-dialog.js): what the agent said, what
// changed, the steps, and the review's findings about it.

import { dialogSection, diffView, reviewSection } from "./dialog-parts.js";
import { el, plainButton } from "./dom.js";
import { fillInlineMarkdown, labeledMarkdown, markdownView } from "./markdown-view.js";
import { findingMemoryLink } from "./memory-tab.js";
import { fullPlace } from "./note-place.js";
import { foldRun } from "./run-fold.js";
import { isLive, openQuestion, statusLine } from "./run.js";
import { agentSaid, runFailure } from "./run-reply.js";
import { changedFiles, fileDiffs, fileStats, noteHistory, runStatus } from "./status.js";

// The sections of `run` for `note`. `openRun()` opens the run, where a permission is asked for;
// `review` is `{ of, names, isBusy, start }`, the run's review or null, the reviewers' names,
// whether none can start now and what starts one; `openMemory(id)` opens a memory.
export function runSections(note, run, { openRun, review, openMemory }) {
  return [
    dialogSection(`What ${run.agent} said about ${note.id}`, saidView(note, run, openRun)),
    ...changedSection(note, run),
    dialogSection(`History · ${run.id} · ${run.agent}`, historyView(note, run)),
    findingsSection(note, run, review, openMemory),
  ];
}

function saidView(note, run, openRun) {
  const line = agentSaid(run, note.id);
  if (line !== null) return fillInlineMarkdown(el("div", "note-dialog-said"), line);

  const asksHere = Boolean(openQuestion(foldRun(run.entries).items));
  const words = {
    starting: `${run.agent} is starting.`,
    working: `${run.agent} is working on it. Its line comes when the run ends.`,
    needs: asksHere
      ? `${run.agent} is waiting for your answer above.`
      : `${run.agent} is waiting for you in the run.`,
    silent: `Nothing: the run ended without a line for ${note.id}.`,
    stopped: "Nothing: the run was stopped before the agent wrote its summary.",
    failed: run.problem ?? runFailure(run) ?? "The run failed.",
  }[runStatus(note, run).kind];
  const text = el("div", "note-dialog-said muted", words ?? "");
  // A permission request with no allow option waits in the run, not here.
  if (run.status === "waiting" && !asksHere) {
    const go = plainButton("button note-dialog-run", "Open the run");
    go.addEventListener("click", openRun);
    text.append(" ", go);
  }

  return text;
}

// What the run did to the note's file, whole: the card only says the note's status. A folder
// note lists the files instead (status.js, `changedFiles`). None when it changed nothing.
function changedSection(note, run) {
  const diffs = fileDiffs(note, run);
  if (diffs.length === 0) return [];

  const { added, removed } = fileStats(note, run);
  const isFolder = note.target === "folder";
  const part = dialogSection(
    `What changed in ${fullPlace(note)}`,
    isFolder ? filesView(changedFiles(note, run)) : diffsView(diffs),
  );
  part.firstChild.append(el("span", "note-dialog-stats", `+${added} -${removed}`));

  return [part];
}

// The files changed under a folder, one line each with its own lines added and removed.
function filesView(files) {
  const list = el("ol", "note-dialog-history");
  for (const { path, added, removed } of files) {
    list.append(stepView("tool", ["target", path], ["state", `+${added} -${removed}`]));
  }

  return list;
}

function diffsView(diffs) {
  const view = el("div", "note-dialog-diffs");
  for (const diff of diffs) view.append(diffView(diff));

  return view;
}

function historyView(note, run) {
  const list = el("ol", "note-dialog-history");
  const others = run.notes.filter((id) => id !== note.id);
  const sentWith = others.length ? ` with ${others.join(", ")}` : " alone";
  list.append(el("li", "", `Sent to ${run.agent}${sentWith}`));
  for (const step of noteHistory(note, run)) {
    list.append(
      step.kind === "tool"
        ? stepView("tool", ["verb", step.verb], ["target", step.target], ["state", step.state])
        : stepView(
            "step",
            ["verb", step.status === "completed" ? "done" : "plan"],
            ["target", step.text],
          ),
    );
  }

  if (!isLive(run)) list.append(el("li", "end", `Run ended: ${statusLine(run).text}`));

  return list;
}

// A line of a list, of `parts`, each a class and its text; a state of none is left out.
function stepView(className, ...parts) {
  const item = el("li", className);
  for (const [name, text] of parts) {
    if (name !== "state" || text) item.append(el("span", name, text));
  }

  return item;
}

// The review of the note's run: the Review button, and every finding about this note with
// its verdict, in full (docs/design.md, "Reviews").
function findingsSection(note, run, { of: review, names, isBusy, start }, openMemory) {
  const findings = review?.findings.filter((finding) => finding.note === note.id) ?? [];
  const about = review ? ` · ${findings.length} about ${note.id}` : "";
  const part = reviewSection(`Review of ${run.id}${about}`, {
    reviewed: Boolean(review),
    names,
    busy: isBusy,
    start,
    hintClass: "note-dialog-said muted",
  });
  if (review && findings.length === 0) {
    const none = `No finding about ${note.id}; ${review.findings.length} about the run.`;
    part.append(el("div", "note-dialog-said muted", none));
  }

  part.append(...findings.map((finding) => findingView(finding, openMemory)));

  return part;
}

function findingView({ id, path, line, text, fix, verdict, memory }, openMemory) {
  const item = el("div", "review-finding");
  const head = el("div", "review-finding-head");
  head.append(
    el("span", "note-id", id),
    el("span", `review-verdict ${verdict.word.replace(" ", "-")}`, verdict.word),
  );
  if (path) head.append(el("span", "note-dialog-where", line ? `${path}:${line}` : path));
  item.append(head, markdownView(text));
  if (fix) item.append(labeledMarkdown("Proposed fix", fix, "md-soft"));
  if (verdict.text) {
    item.append(fillInlineMarkdown(el("div", "note-dialog-said"), `Judged: ${verdict.text}`));
  }

  // The id alone: the run dialog and the changes view read the summary.
  if (memory) item.append(findingMemoryLink(memory, null, openMemory));

  return item;
}
