// The list of the projects screen: a line for each project, and one to open a folder.

import { $, el, nothingFocused, plainButton } from "./dom.js";
import { showToast } from "./toast.js";
import { uiIcon } from "./ui-icons.js";

// The projects a digit opens.
const NUMBERED = 9;

// `state` is the page's state (`projectOpen`, `repo`, `switching`), and `projectState()` says
// how the open project stands, `{ tone, text }`. `openProject(path)`, `chooseFolder()` and
// `goBack()`, to what the list was shown over, run from the lines. `onRemoved(path)` runs once a
// project was removed from the list.
export function projectList({
  state,
  welcomeEl,
  projectState,
  openProject,
  chooseFolder,
  goBack,
  onRemoved,
}) {
  const listEl = $("recent");
  let projects = [];

  // Whether the list was read: empty before that says nothing.
  let known = false;
  // Counts the reads and removals, so an answer knows whether a later one overtook it.
  let asked = 0;
  const removing = new Set();

  // The open project first, the others as they were opened last, and Open a folder. With none of
  // them yet, opening one is all the page asks for (`is-first`). The line that had the focus
  // keeps it; without one, the line at `restoreFocusAt` takes it if nothing else has it.
  function draw(restoreFocusAt = -1) {
    const here = state.projectOpen ? state.repo : null;
    const others = projects.filter(({ path }) => path !== here?.root);

    // The open project takes the first number.
    const firstNumber = here ? 2 : 1;
    const lines = others.map((project, index) => projectLine(project, index + firstNumber));
    if (here) lines.unshift(hereLine(here));
    lines.push(folderLine());

    const focused = focusedAt();
    listEl.replaceChildren(...lines);
    const first = known && lines.length === 1;
    welcomeEl.classList.toggle("is-first", first);
    $("welcome-title").textContent = first ? "Open a project" : "Projects";

    const focusAt = focused < 0 && nothingFocused() ? restoreFocusAt : focused;
    if (focusAt >= 0) focusLine(lines[Math.min(focusAt, lines.length - 1)]);
  }

  function projectLine(project, number) {
    const path = homeShort(project.path);
    const node = tile({
      number: number <= NUMBERED ? String(number) : "",
      name: project.name,
      where: project.exists ? folderOf(path) : "Moved or deleted",
      title: project.exists ? path : `${path}\nMoved or deleted`,
      run: () => openProject(project.path),
    });
    node.disabled = !project.exists;

    const removeButton = plainButton("project-remove");
    removeButton.disabled = removing.has(project.path);
    const label = `Remove ${project.name} from Projects and the Hub`;
    removeButton.title = label;
    removeButton.setAttribute("aria-label", label);
    removeButton.append(uiIcon("close"));

    const slot = el("div", `project-slot${project.exists ? "" : " is-missing"}`);
    removeButton.addEventListener("click", () => void remove(project.path, slot, removeButton));
    slot.append(node, removeButton);

    return slot;
  }

  function hereLine(here) {
    const { tone, text } = projectState();
    const node = tile({
      tone,
      number: "1",
      name: here.name,
      // "Open now" says the tile is the project open, not what opening it does (#364).
      where: text ? `Open now, ${text}` : "Open now",
      title: [homeShort(here.root ?? ""), text].filter(Boolean).join("\n"),
      run: () => goBack(),
    });
    node.setAttribute("aria-current", "true");

    return node;
  }

  function folderLine() {
    const node = tile({
      icon: "plus",
      name: "Open a folder…",
      where: "⌘O",
      title: "Open a folder, or drop one on the window (⌘O)",
      run: chooseFolder,
    });
    node.id = "open-folder";

    return node;
  }

  async function load() {
    const turn = ++asked;
    const response = await fetch("api/recent");
    if (turn !== asked || removing.size > 0) return;

    projects = response.ok ? await response.json() : [];
    const waited = !known && !state.projectOpen;
    known = response.ok;
    draw();

    // Nothing was drawn to take the focus as the screen showed.
    if (waited && !welcomeEl.hidden) focusFirst();
  }

  async function remove(path, slot, button) {
    if (removing.has(path)) return;

    const focusAt = slot.contains(document.activeElement) ? [...listEl.children].indexOf(slot) : -1;
    removing.add(path);
    const turn = ++asked;
    button.disabled = true;
    const { left, failure } = await sendRemoval(path);
    removing.delete(path);
    if (failure) {
      showToast(failure, "fail");
      draw(focusAt);

      return;
    }

    // An answer another request overtook may name what that one removed.
    const isLatest = turn === asked;
    const isLast = removing.size === 0;
    projects = isLatest && isLast ? left : projects.filter((project) => project.path !== path);
    draw(focusAt);
    onRemoved(path);
    if (!isLatest && isLast) void load();
  }

  // The keys of the screen: a digit opens the project it numbers, and the arrows move down and
  // up the list. Returns whether the key was one of them.
  function key(event) {
    if (event.metaKey || event.ctrlKey || event.altKey) return false;

    // A key typed into a field is the field's.
    const target = event.target;
    if (target?.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target?.tagName ?? "")) {
      return false;
    }

    const lines = [...listEl.children];
    if (/^[1-9]$/.test(event.key)) {
      // A key held down opens once, and nothing opens over a project that is opening.
      if (event.repeat || state.switching) return false;

      // The last line is Open a folder, which has no number.
      const line = lines.slice(0, -1)[Number(event.key) - 1];
      if (!line || tileOf(line).disabled) return false;

      event.preventDefault?.();
      tileOf(line).click();

      return true;
    }

    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step || lines.length === 0) return false;

    event.preventDefault?.();
    const last = lines.length - 1;
    const at = focusedAt();
    const next = at < 0 ? (step > 0 ? 0 : last) : at + step;
    focusLine(lines[Math.max(0, Math.min(last, next))]);

    return true;
  }

  // Which line has the focus, or -1.
  function focusedAt() {
    return [...listEl.children].findIndex((line) => line.contains(document.activeElement));
  }

  function focusFirst() {
    if (listEl.firstElementChild) focusLine(listEl.firstElementChild);
  }

  return {
    draw,
    load,
    key,
    focusFirst,
    isKnown: () => known,
  };
}

// Asks the Rust process to remove `path` from the list: `left` is the list without it, or
// `failure` why it is still there.
async function sendRemoval(path) {
  try {
    const response = await fetch(`api/recent?path=${encodeURIComponent(path)}`, {
      method: "DELETE",
    });
    if (response.ok) return { left: await response.json() };

    const why = await response.text().catch(() => `HTTP ${response.status}`);

    return { failure: why || "Could not remove project." };
  } catch (error) {
    return { failure: `Could not remove project: ${error}` };
  }
}

// A line of the list: `number` (the digit that opens it) or `icon`, `name`, and at the end
// `where` it is or how it stands; `title` is its hover text.
function tile({ icon = null, tone = "rest", number = "", name, where, title, run }) {
  const node = plainButton(`project-tile tone-${tone}`);
  node.title = title;
  const lead = el("span", "project-number", number);
  if (icon) lead.append(uiIcon(icon));
  node.append(lead, el("span", "tile-name", name), el("span", "project-where", where));
  node.addEventListener("click", run);

  return node;
}

// The tile of a line of the list: the line itself, or the one in its slot.
function tileOf(line) {
  return line.classList.contains("project-slot") ? line.firstElementChild : line;
}

// The tile of a project moved or deleted takes no focus, so its remove button does.
function focusLine(line) {
  const node = tileOf(line);
  (node.disabled ? line.lastElementChild : node).focus();
}

function homeShort(path) {
  return path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");
}

// The folder `path` is in: the name stands before it on the line already.
function folderOf(path) {
  return path.replace(/\/[^/]*\/?$/, "") || "/";
}
