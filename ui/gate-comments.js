// What was said on an issue since the comments its plan was made with were read, for the engineer
// to know before they approve it: at its gate in the open project (runs-view-gate.js), and on the
// sheet that answers one elsewhere (hub-answer-gate.js).

import { countText, el, errorText } from "./dom.js";
import { formatAge } from "./hub.js";
import { fetchJson, queryOf } from "./hub-load.js";
import { wordsOf } from "./markdown-view.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";

// The newest named, and the most characters shown of each.
const SHOWN = 3;
const MAX_WORDS = 280;
// Read again when the gate is drawn this long after, in milliseconds.
const READ_FOR = 60_000;
const LOOK_EVERY = 5000;
const KEPT = 12;
// As GitHub calls those who may be able to write to the repository: only theirs reach an agent
// (src/github/issue_talk.rs).
const INSIDERS = new Set(["OWNER", "MEMBER", "COLLABORATOR"]);
const POSTED_PLAN = "<!-- postil-plan:";

// Those of `comments` made after `since` (in seconds) that say something, the newest first.
// A plan posted from Postil is none.
export function saidSince(comments, since) {
  return comments
    .filter(({ createdAt }) => Date.parse(createdAt) > since * 1000)
    .filter(({ body }) => !body.startsWith(POSTED_PLAN) && wordsOf(body))
    .toSorted((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
}

const rows = new Map();
let timer = null;

// What was said on the issue of `pipe`, a pipeline at its gate in the repository at `repoPath`,
// that its plan does not know of; null when it is not known what the plan was made with. The same
// node each time, filled in once GitHub told.
export function gateComments(pipe, repoPath) {
  const since = pipe.planReadTo;
  if (pipe.kind !== "issue" || since === undefined || since === null || !repoPath) return null;

  const key = [repoPath, pipe.id, since].join("\n");
  let row = rows.get(key);
  if (!row) {
    row = { node: el("div", "gate-said"), readAt: 0, pipe, repoPath };
    row.node.hidden = true;
    rows.set(key, row);
    if (rows.size > KEPT) rows.delete(rows.keys().next().value);
  }
  readOld(row);
  // A gate that waits is not drawn again: what is said meanwhile is looked for while it shows.
  timer ??= setInterval(() => {
    for (const each of rows.values()) if (each.node.isConnected) readOld(each);
  }, LOOK_EVERY);

  return row.node;
}

function readOld(row) {
  if (document.hidden || Date.now() - row.readAt < READ_FOR) return;

  row.readAt = Date.now();
  void fill(row.node, row.pipe, row.repoPath);
}

async function fill(node, { number, planReadTo }, repoPath) {
  const query = queryOf({ repo: repoPath, number });
  let parts;
  try {
    const { comments } = await fetchJson(`api/hub/issue/comments?${query}`);
    parts = saidParts(saidSince(comments, planReadTo), planReadTo === 0);
  } catch (error) {
    const says = `Whether the issue has comments newer than this plan is not known: ${errorText(error)}`;
    parts = [el("p", "brief-quiet", says)];
  }
  node.hidden = parts.length === 0;
  node.replaceChildren(...parts);
}

function saidParts(said, isUnread) {
  if (said.length === 0) return [];

  const head = el("p", "gate-said-head tone-attention");
  const count = countText(said.length, "comment");
  const says = isUnread
    ? `The issue's comments could not be read for this plan: it has ${count}`
    : `${count} on the issue since this plan was made`;
  head.append(uiIcon("ask"), el("strong", "", says));

  const lines = said.slice(0, SHOWN).map(({ author, association, createdAt, body }) => {
    const line = el("p", "gate-said-line");
    const words = written(wordsOf(body));
    const text = words.length > MAX_WORDS ? `${words.slice(0, MAX_WORDS)}…` : words;
    const from = INSIDERS.has(association) ? "" : ", not given to the agents";
    const about = `${formatAge(createdAt)}${from}`;
    line.append(
      el("strong", "", `@${author || "ghost"}`),
      el("span", "brief-quiet", ` ${about} `),
      text,
    );

    return line;
  });
  if (!said.some(({ association }) => INSIDERS.has(association))) return [head, ...lines];

  const goes =
    "Those by people who can write to the repository are read by the planner when you ask for " +
    "another plan, and by the implementer when you approve.";

  return [head, ...lines, el("p", "brief-quiet", goes)];
}
