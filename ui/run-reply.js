// What a run's agent said: its reply, its line on a note or finding, its report, and the pull
// request it wrote; and how the run ended, or why it failed. Apart from the document, so
// `node --test` runs it.

import { foldRun } from "./run-fold.js";

// Why `run` ended, or null: a summary of the run list names it, a run read whole has it in its
// last entry.
export function endReason(run) {
  return run.endReason ?? run.entries?.findLast((entry) => entry.kind === "ended")?.reason ?? null;
}

// What the agent said about note `id`: the last line of its messages that starts with the id,
// as the prompt asks it to end ("list each note id with one line on what you did", src/notes.rs
// `prompt`). Agents write that list in Markdown: `N3: …`, `- N3 — …`, `**N3**: …`, `1. [N3] …`,
// and often put the note's place in brackets after the id, as Claude did on 2026-11-23:
// "- **N1** (`src/acp.rs:36-37`): No change…". Null when no line does.
// Precompiled pattern matching any note/finding id line (`N3: …`, `- **N1** (src/a.rs:1): …`,
// `F1: accepted — …`). Parsed once per `run.entries` length and cached in `saidCache` so
// streaming frames do O(1) lookups instead of compiling regexes and re-splitting every message.
const SAID_LINE =
  /^\s*(?:[-*+]|\d+[.)])?\s*(?:\*\*|__|\x60)?\[?([A-Za-z][A-Za-z0-9]*(?:[-_][A-Za-z0-9]+)*)\]?(?:\*\*|__|\x60)?(?:\s*\([^)]*\))?\s*(?::\*\*|:__|[:.)\-–—])\s*(?:\*\*|__)?\s*(\S.*)$/;

const SIMPLE_ID = /^[A-Za-z][A-Za-z0-9]*(?:[-_][A-Za-z0-9]+)*$/;

const saidCache = new WeakMap();

function saidMapFor(entries) {
  const cached = saidCache.get(entries);
  if (cached && cached.len === entries.length) return cached.map;

  const map = new Map();
  for (const item of foldRun(entries).items) {
    if (item.type !== "message") continue;
    for (const text of item.text.split("\n")) {
      const match = SAID_LINE.exec(text);
      if (match) map.set(match[1], match[2].trim());
    }
  }

  saidCache.set(entries, { len: entries.length, map });

  return map;
}

export function escapeRegExp(text) {
  return String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function agentSaid(run, id) {
  if (SIMPLE_ID.test(id)) {
    return saidMapFor(run.entries).get(id) ?? null;
  }

  const escaped = escapeRegExp(id);
  const line = new RegExp(
    String.raw`^\s*(?:[-*+]|\d+[.)])?\s*(?:\*\*|__|\x60)?\[?${escaped}\]?(?:\*\*|__|\x60)?` +
      String.raw`(?:\s*\([^)]*\))?\s*(?::\*\*|:__|[:.)\-–—])\s*(?:\*\*|__)?\s*(\S.*)$`,
  );
  let said = null;
  for (const item of foldRun(run.entries).items) {
    if (item.type !== "message") continue;
    for (const text of item.text.split("\n")) {
      const match = line.exec(text);
      if (match) said = match[1].trim();
    }
  }

  return said;
}

// Why a failed run failed, from its log, or null.
export function runFailure(run) {
  return run.entries.findLast((entry) => entry.kind === "failed")?.error ?? null;
}

// The agent's reply in a run: its messages, joined. Joined once per fold (run-fold.js, `foldRun`,
// whose items are one list per entries list): each frame of a streaming run asks several
// times, for the dialogs' keys and for the text they write in place, and a reply is long.
const replies = new WeakMap();

export function replyText(run) {
  const { items } = foldRun(run.entries);
  let text = replies.get(items);
  if (text === undefined) {
    text = items
      .filter((item) => item.type === "message")
      .map((item) => item.text.trim())
      .join("\n\n");
    replies.set(items, text);
  }

  return text;
}

// What the run's author's report entries say (src/report.rs), logged with its end when its
// turn ended well: `{report, problem}`, one of them null; null for a run with neither entry.
export function reportOf(run) {
  const entry = run.entries.findLast(
    (entry) => entry.kind === "report" || entry.kind === "noReport",
  );
  if (!entry) return null;
  return { report: entry.report ?? null, problem: entry.problem ?? null };
}

// What the run dialog says about a run's report, or null when there is nothing to say: that
// the agent gave none, or that parts of it were left out.
export function reportNotice(run) {
  const entry = reportOf(run);
  if (!entry) return null;
  if (!entry.report) return `No report from the agent: ${entry.problem}`;

  const { cut } = entry.report;
  if (cut === 0) return null;

  return `${cut} ${cut === 1 ? "part" : "parts"} of the agent's report could not be used`;
}

// `text` without the author's report block, which the run dialog does not show as prose:
// `block` is the block's text as src/report.rs read it from the reply, so the page removes
// exactly what was read and never finds another block by a rule of its own. Its last
// occurrence that starts a line, after blanks at most, as the server's block does; the text
// as it was when there is none.
export function withoutReport(text, block) {
  return withBlockAs(text, block, "");
}

// `text` with `put` where the last occurrence of `block` that starts a line is, a paragraph
// of its own, or with nothing there when `put` is empty; `text` as it was without one.
function withBlockAs(text, block, put) {
  if (!block) return text;
  for (let at = text.lastIndexOf(block); at !== -1; at = text.lastIndexOf(block, at - 1)) {
    const lineStart = text.lastIndexOf("\n", at - 1) + 1;
    if (/^[ \t]*$/.test(text.slice(lineStart, at))) {
      const before = text.slice(0, at).trimEnd();
      const after = text.slice(at + block.length).trim();
      return [before, put, after].filter(Boolean).join("\n\n");
    }
    if (at === 0) break;
  }
  return text;
}

// The pull request's title and text the run's agent wrote between marks in its reply, as the
// server read them when its turn ended well (`pullText`, src/written.rs): `{title, body,
// block}`, or null for a run that wrote none.
export function pullTextOf(run) {
  return run.entries.findLast((entry) => entry.kind === "pullText") ?? null;
}

// The reply as the run dialog shows it: without the report block when the run has a report,
// and with the pull request its agent wrote drawn as a title and its text, once, where the
// marks were, rather than the marks themselves.
export function replyShown(run) {
  let text = replyText(run);
  const report = reportOf(run)?.report;
  if (report) text = withoutReport(text, report.block);
  const pull = pullTextOf(run);
  if (pull) text = withBlockAs(text, pull.block, `**Pull request: ${pull.title}**\n\n${pull.body}`);

  return text;
}
