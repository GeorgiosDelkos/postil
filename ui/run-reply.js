// What a run's agent said: its reply, its line on a note or finding, its report, and the pull
// request it wrote; and how the run ended, or why it failed. Apart from the document, so
// `node --test` runs it.

import { foldRun } from "./run-fold.js";

// Why `run` ended, or null: a summary of the run list names it, a run read whole has it in its
// last entry.
export function endReason(run) {
  return run.endReason ?? run.entries?.findLast((entry) => entry.kind === "ended")?.reason ?? null;
}

// The pattern of a line that says something of an id matching `id`, as the agents write them
// (`N3: …`, `- **N1** (src/a.rs:1): …`, `F1: accepted — …`): the id, then what is said.
const saidLine = (id) =>
  new RegExp(
    String.raw`^\s*(?:[-*+]|\d+[.)])?\s*(?:\*\*|__|\x60)?\[?(${id})\]?(?:\*\*|__|\x60)?` +
      String.raw`(?:\s*\([^)]*\))?\s*(?::\*\*|:__|[:.)\-–—])\s*(?:\*\*|__)?\s*(\S.*)$`,
  );

// The same for any note or finding id, compiled once. What it finds is kept in `saidCache` per
// `run.entries` length, so streaming frames do O(1) lookups instead of compiling regexes and
// re-splitting every message.
const ANY_ID = "[A-Za-z][A-Za-z0-9]*(?:[-_][A-Za-z0-9]+)*";
const SAID_LINE = saidLine(ANY_ID);
const SIMPLE_ID = new RegExp(`^${ANY_ID}$`);

const saidCache = new WeakMap();

// What the messages of `entries` say of each id, by the lines that match `pattern`: the last of
// each id counts.
function saidIn(entries, pattern) {
  const said = new Map();
  for (const item of foldRun(entries).items) {
    if (item.type !== "message") continue;
    for (const text of item.text.split("\n")) {
      const match = pattern.exec(text);
      if (match) said.set(match[1], match[2].trim());
    }
  }

  return said;
}

function saidMapFor(entries) {
  const cached = saidCache.get(entries);
  if (cached && cached.len === entries.length) return cached.map;

  const map = saidIn(entries, SAID_LINE);
  saidCache.set(entries, { len: entries.length, map });

  return map;
}

export function escapeRegExp(text) {
  return String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

// What the agent said about note `id`: the last line of its messages that starts with the id,
// as the prompt asks it to end ("list each note id with one line on what you did", src/notes.rs
// `prompt`). Agents write that list in Markdown: `N3: …`, `- N3 — …`, `**N3**: …`, `1. [N3] …`,
// and often put the note's place in brackets after the id, as Claude did on 2026-11-23:
// "- **N1** (`src/acp.rs:36-37`): No change…". Null when no line does.
export function agentSaid(run, id) {
  if (SIMPLE_ID.test(id)) {
    return saidMapFor(run.entries).get(id) ?? null;
  }

  return saidIn(run.entries, saidLine(escapeRegExp(id))).get(id) ?? null;
}

// A line that rules on a finding, as `parse_verdicts` in src/lane.rs reads it: the Markdown a judge
// may put around it, the finding's number, what stands between it and the colon outside brackets,
// and the ruling. "open" is the review of a run's own (src/review.rs, `judge_prompt`).
const RULING_LINE =
  /^[-*•+#>\s]*(?:\d+[.)])?[*`_\s[]*F0*(\d+)(?![A-Za-z0-9])((?:\([^)]*\)|\[[^\]]*\]|[^:([])*):[*`_\s]*((accepted|rejected|open)(?![a-z0-9]).*)$/i;

const rulingsCache = new WeakMap();

// What the judge `run` ruled on finding `id`: `{ word, text }`, the last line with a ruling, or
// null. Read once per length of its entries, as `saidMapFor` is.
export function rulingOf(run, id) {
  const { entries } = run;
  let cached = rulingsCache.get(entries);
  if (cached?.len !== entries.length) {
    const rulings = new Map();
    const messages = foldRun(entries).items.filter((item) => item.type === "message");
    for (const line of messages.flatMap((item) => item.text.split("\n"))) {
      const [, number, , said, word] = RULING_LINE.exec(line) ?? [];
      if (!number) continue;

      const text = said.replace(/[*`_\s]+$/, "");
      rulings.set(`F${number}`, { word: word.toLowerCase(), text });
    }

    cached = { len: entries.length, rulings };
    rulingsCache.set(entries, cached);
  }

  return cached.rulings.get(id) ?? null;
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

// What the run's agent said last, without its report: what it did, where the whole reply also
// tells how it went about it. "" when it said nothing.
export function closingText(run) {
  const last = foldRun(run.entries).items.findLast(
    (item) => item.type === "message" && item.text.trim() !== "",
  );

  return withoutReport(last?.text.trim() ?? "", reportOf(run)?.report?.block);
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
//
// The server reads those marks when the turn ends: until then they are drawn from the text itself.
export function replyShown(run) {
  let text = replyText(run);
  const report = reportOf(run)?.report;
  if (report) text = withoutReport(text, report.block);
  const pull = pullTextOf(run);
  if (pull) {
    return withBlockAs(text, pull.block, `**Pull request: ${pull.title}**\n\n${pull.body}`);
  }

  return UNDER_WAY.has(run.status) ? withoutOpenMarks(text) : text;
}

const UNDER_WAY = new Set(["starting", "running", "waiting", "cancelling"]);

// `text` of a reply still being written, with the marks of a pull request's text, each at the start
// of a line, drawn as `replyShown` draws a whole block; the last of them may not be there yet.
function withoutOpenMarks(text) {
  const open = /^<pull-request>\s*(?:<title>([^\n]*?)(?:<\/title>|$)\s*)?(?:<body>\s*)?/m.exec(
    text,
  );
  if (!open) return text;

  const title = open[1] ? `**Pull request: ${open[1]}**\n\n` : "";
  const rest = text.slice(open.index + open[0].length);
  // The last pair closes it, as the server reads it: the text itself can hold a `</body>`.
  const close = [...rest.matchAll(/^<\/body>\s*<\/pull-request>/gm)].at(-1);
  const body = close
    ? `${rest.slice(0, close.index).trimEnd()}\n\n${rest.slice(close.index + close[0].length)}`
    : `\n${rest}`.replace(/\n(?:<\/body>\s*)?(?:<\/?[a-z-]*)?$/, "").replace(/^\n/, "");

  return (text.slice(0, open.index) + title + body).trimEnd();
}
