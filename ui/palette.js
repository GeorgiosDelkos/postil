// Find or do anything (Cmd-K): one box over the page that finds work, files and commands, and
// runs the one picked.

import { el, errorText, isComposing } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { rank, splitLine } from "./fuzzy.js";

const SHOWN = 9;

// The entries matching `query`, best first: those that name it in order of `entries` when it
// is empty. An entry is `{ id, icon, label, place?, tag?, key?, words?, run, atLine? }`. Its
// `place`, shown before the tag, is found only through `words`, which keep the entries' order.
// One with `atLine` is a file, which a query ending in `:N` ("fees.py:22", as the sidebar's
// finder takes) finds by the rest and opens at line N, `atLine(N)`. The files found so come
// first, and after them what matches the query whole: fuzzy, the rest finds a file in nearly
// any project, and a work item or command whose name ends in `:N` would be hidden.
export function matchEntries(query, entries, limit = SHOWN) {
  const { text, line } = splitLine(query);
  if (line === null) return matchQuery(query, entries, limit);

  const files = matchQuery(
    text,
    entries.filter((entry) => entry.atLine),
    limit,
  );
  const atLine = files.map((entry) => ({
    ...entry,
    id: `${entry.id}:${line}`,
    label: `${entry.label}:${line}`,
    run: () => entry.atLine(line),
  }));
  const shown = new Set(files);
  const whole = matchQuery(query, entries, limit).filter((entry) => !shown.has(entry));

  return [...atLine, ...whole].slice(0, limit);
}

function matchQuery(query, entries, limit) {
  if (!query.trim()) return entries.filter((entry) => !entry.quiet).slice(0, limit);

  const byText = new Map();
  for (const entry of entries) {
    // A name shared by two entries keeps both: the second is told apart by a trailing space,
    // which no query contains once `rank` has dropped its spaces.
    let text = [entry.label, entry.tag].filter(Boolean).join(" ");
    while (byText.has(text)) text += " ";
    byText.set(text, entry);
  }

  const found = rank(query, [...byText.keys()], limit).map((match) => byText.get(match.path));

  // The extra words are not on screen, so letters scattered over them would read as a mistake:
  // they match as typed, after every name.
  const typed = query.trim().toLowerCase();
  const named = new Set(found);
  const worded = entries.filter(
    (entry) => !named.has(entry) && entry.words?.toLowerCase().includes(typed),
  );

  return [...found, ...worded].slice(0, limit);
}

// `entries()` returns what can be found now, of which `limit` show. An entry's `pick` runs as it
// is picked, before the box closes, and its `run` after; `onClose` runs however the box closes.
export function palette({
  dialogEl,
  entries,
  label = "Find or do anything",
  limit = SHOWN,
  onClose = null,
  onError = null,
}) {
  let found = [];
  let at = 0;

  dialogEl.className = "palette";
  const input = el("input", "palette-input");
  input.type = "text";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-expanded", "true");
  input.setAttribute("aria-controls", `${dialogEl.id}-list`);
  const list = el("div", "palette-list");
  list.id = `${dialogEl.id}-list`;
  list.setAttribute("role", "listbox");
  dialogEl.replaceChildren(input, list);

  function mark(index) {
    at = index;
    [...list.children].forEach((row, i) => {
      row.setAttribute("aria-selected", String(i === at));
      if (i === at) {
        input.setAttribute("aria-activedescendant", row.id);
        row.scrollIntoView({ block: "nearest" });
      }
    });
  }

  function draw(first = 0) {
    found = matchEntries(input.value, entries(), limit);
    const rows = found.map((entry, index) => {
      const row = el("div", "palette-row");
      row.id = `${dialogEl.id}-${index}`;
      row.setAttribute("role", "option");
      row.append(uiIcon(entry.icon, "", entry.kind), el("span", "palette-label", entry.label));
      if (entry.place) row.append(el("span", "palette-place", entry.place));
      if (entry.tag) row.append(el("span", "palette-tag num", entry.tag));
      if (entry.key) row.append(el("kbd", "", entry.key));
      row.addEventListener("mousemove", () => {
        if (at !== index) mark(index);
      });
      row.addEventListener("click", () => run(index));

      return row;
    });
    list.replaceChildren(...rows);
    if (rows.length === 0) {
      input.removeAttribute("aria-activedescendant");
      list.append(el("p", "palette-none", "Nothing by that name"));
    } else {
      mark(Math.min(first, rows.length - 1));
    }
  }

  function run(index) {
    const entry = found[index];
    if (!entry) return;

    entry.pick?.();
    dialogEl.close();
    Promise.resolve()
      .then(() => entry.run?.())
      .catch((error) => onError?.(errorText(error)));
  }

  input.addEventListener("input", () => draw());
  input.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && found.length > 0) {
      event.preventDefault();
      mark((at + step + found.length) % found.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      run(at);
    } else if (event.metaKey && event.key.toLowerCase() === "k") {
      event.preventDefault();
      dialogEl.close();
    }
  });
  dialogEl.addEventListener("click", (event) => {
    if (event.target === dialogEl) dialogEl.close();
  });

  if (onClose) dialogEl.addEventListener("close", onClose);

  return {
    // `label` names the box this time, and `first` is the row marked as it opens.
    open({ label: named = label, first = 0 } = {}) {
      if (dialogEl.open) return;

      dialogEl.setAttribute("aria-label", named);
      input.placeholder = named;
      input.setAttribute("aria-label", named);
      input.value = "";
      draw(first);
      dialogEl.showModal();
      input.focus();
    },
  };
}
