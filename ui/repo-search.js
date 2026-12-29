// The file list's Search mode (file-list.js): a text looked for in the repository's files
// (`git grep`, `GET api/search`), and the matches by file.

import { el, errorText, plainButton } from "./dom.js";
import { lowerAligned } from "./fuzzy.js";

// How long the box must be left alone before its text is searched for.
const SEARCH_DELAY = 180;

// The most characters shown before a match: the rail is narrow, and cuts what is past its edge.
const LEAD = 6;

// The fewest characters worth cutting off a line.
const CUT = 5;

// `onChange()` is called at each change of what `current()` gives: `{ query, busy, error,
// matches }`, a new object each time.
export function repoSearch(onChange) {
  let current = { query: "", busy: false, error: null, matches: [] };
  let timer = null;
  // Numbers the searches: the answer of one that is not the last is dropped, also once the box
  // was cleared or the mode left.
  let latest = 0;

  function stop() {
    clearTimeout(timer);
    latest += 1;
  }

  function start(query) {
    stop();
    change({ query, busy: query !== "" });
    if (query) timer = setTimeout(search, SEARCH_DELAY, query, latest);
  }

  async function search(query, number) {
    let found;
    try {
      const response = await fetch(`api/search?q=${encodeURIComponent(query)}`);
      if (!response.ok) throw new Error(await response.text());

      found = { matches: (await response.json()).matches ?? [] };
    } catch (error) {
      found = { error: errorText(error) };
    }

    if (number === latest) change({ query, ...found });
  }

  function change(next) {
    current = { busy: false, error: null, matches: [], ...next };
    onChange();
  }

  return { start, stop, current: () => current };
}

// What the list shows for a search's `current()`. `openHit(path, line)` opens a match.
export function searchResults({ query, busy, error, matches }, openHit) {
  const text = whyNoMatches({ query, busy, error, matches });
  if (text) return el("div", "empty", text);

  const byPath = new Map();
  for (const match of matches) {
    if (!byPath.has(match.path)) byPath.set(match.path, []);
    byPath.get(match.path).push(match);
  }

  const groups = document.createDocumentFragment();
  for (const [path, hits] of byPath) {
    const group = el("div", "search-group");
    group.append(el("div", "search-group-path", `${path} (${hits.length})`));
    for (const hit of hits) group.append(hitButton(hit, query, openHit));
    groups.append(group);
  }

  return groups;
}

// What is said in place of the matches, or null when there are some to show.
function whyNoMatches({ query, busy, error, matches }) {
  if (!query) return "Type to search the repository (git grep).";
  if (busy) return "Searching…";

  return error || (matches.length === 0 ? "No matches. Ignored files are not searched." : null);
}

// The matched line `text` from shortly before `query` on, so that the row shows the match.
export function hitText(text, query) {
  const whole = text.trim();
  const at = lowerAligned(whole).indexOf(lowerAligned(query.trim()));
  if (at < LEAD + CUT) return whole;

  // Never from the second half of a character of two units.
  const from = whole.codePointAt(at - LEAD - 1) > 0xffff ? at - LEAD + 1 : at - LEAD;

  return `…${whole.slice(from).trimStart()}`;
}

function hitButton({ path, line, text }, query, openHit) {
  const button = plainButton("search-hit");
  button.append(
    el("span", "search-hit-line", String(line)),
    el("span", "search-hit-text", hitText(text, query)),
  );
  button.title = text.trim();
  button.addEventListener("click", () => openHit(path, line));

  return button;
}
