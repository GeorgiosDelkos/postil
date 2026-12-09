// The rules for the window's pane widths: dragging the three dividers and fitting the panes
// into the window. Kept apart from the document so `node --test` runs them. A layout is what
// `api/layout` keeps (src/layout.rs): `{ sidebar, tray, map }`, widths in CSS px, with the
// limits it sends: `{ sidebar: [min, max], tray: [min, max], map: [min, max] }`. The map sits
// inside the code pane, left of the code, and takes room only while it is open.

// The code pane's least width: about 50 columns of code at the default size, enough to read a
// line and its note. Arbitrary.
export const CODE_MIN = 420;

// The map's least width beside the code, as src/layout.rs's `MAP` starts: two diagram nodes
// side by side. A window with no room for both at their least shows one of them, whole.
export const MAP_MIN = 320;

// Navigation lives in the left rail, which is the file list's column: no extra column.
export const RAIL_WIDTH = 0;

// The fixed horizontal space around the floating panes: 10 px outer left/right padding plus two
// 10 px column gaps between the three columns (app.css, body, `--gap`). The map shares the code
// pane's box, so it adds none.
export const GAP = 10;
export const GAPS = 4 * GAP;

// The fixed space with the file list's column drawn or not. The rail always draws it now (it
// shows the inbox in place of the file list); `false` is kept for the maths' own tests.
export const gaps = (filesOpen = true) => (filesOpen ? GAPS : GAPS - GAP);

// How far an arrow key moves a focused divider, and with Shift.
export const STEP = 16;
export const BIG_STEP = 64;

const clamp = (value, [min, max]) => Math.min(Math.max(value, min), max);

// Whether a window `width` px wide is too narrow to show the map and the code side by side,
// each at its least, beside the activity bar, the file list (while open) and the tray at theirs:
// the map then takes the whole code pane, and Cmd-Shift-M switches between it and the code.
function tooNarrow(limits, width, { filesOpen = true } = {}) {
  const sidebarMin = filesOpen ? limits.sidebar[0] : 0;
  return width < RAIL_WIDTH + sidebarMin + limits.tray[0] + MAP_MIN + CODE_MIN + gaps(filesOpen);
}

// The widths to draw for `layout` in a window `width` px wide, and whether the map is too
// narrow to share the code pane (`narrow`). The code pane keeps CODE_MIN, and the map, while
// open, its least too: the tray gives way first, then the map, then the file list (while open),
// none below its minimum. A window too narrow even for that draws the minimums, and the code
// pane is what shrinks. A narrow window shows one of the map and the code at a time, so the side
// panes leave room for the code alone, whichever shows: switching moves no pane.
export function fit(layout, limits, width, { mapOpen = false, filesOpen = true } = {}) {
  const narrow = mapOpen && tooNarrow(limits, width, { filesOpen });
  const sideBySide = mapOpen && !narrow;
  let sidebar = clamp(layout.sidebar, limits.sidebar);
  let tray = clamp(layout.tray, limits.tray);
  let map = clamp(layout.map, limits.map);
  const sidebarUsed = filesOpen ? sidebar : 0;
  let excess =
    RAIL_WIDTH + sidebarUsed + tray + (sideBySide ? map : 0) + CODE_MIN + gaps(filesOpen) - width;
  const give = (current, min) => {
    const given = Math.max(0, Math.min(excess, current - min));
    excess -= given;
    return current - given;
  };
  tray = give(tray, limits.tray[0]);
  if (sideBySide) map = give(map, limits.map[0]);
  if (filesOpen) sidebar = give(sidebar, limits.sidebar[0]);
  return { sidebar, tray, map, narrow };
}

// The widest each pane can be drawn in a window `width` px wide with the code pane at
// CODE_MIN, in the order `fit` takes room back: the file list may take the others' room down
// to their minimums, the map only what the drawn file list leaves beside the tray's minimum,
// the tray only what the drawn file list and map leave. A moved pane is kept at what is
// drawn, so the saved width is the one the owner saw, and every key press moves the divider.
function widest(layout, limits, width, options) {
  const filesOpen = options.filesOpen ?? true;
  const drawn = fit(layout, limits, width, options);
  const drawnSidebar = filesOpen ? drawn.sidebar : 0;
  const map = options.mapOpen && !drawn.narrow;
  const room = width - RAIL_WIDTH - CODE_MIN - gaps(filesOpen);
  return {
    sidebar: Math.min(limits.sidebar[1], room - limits.tray[0] - (map ? limits.map[0] : 0)),
    map: Math.min(limits.map[1], room - drawnSidebar - limits.tray[0]),
    tray: Math.min(limits.tray[1], room - drawnSidebar - (map ? drawn.map : 0)),
  };
}

// `value` at most `max`, then at least `min`: in a window with no room to spare the minimum
// wins, as in `fit`.
const within = (value, min, max) => Math.max(Math.min(value, max), min);

// Each divider: the layout key it sets, and which way an arrow key moves it. Right is
// positive, which widens the file list and the map and narrows the tray.
const DIVIDERS = {
  files: { key: "sidebar", sign: 1 },
  map: { key: "map", sign: 1 },
  tray: { key: "tray", sign: -1 },
};

// The layout with `divider`'s pane at `value`, kept within its limits and what the window
// leaves it.
function moved(layout, limits, width, options, divider, value) {
  const { key } = DIVIDERS[divider];
  const max = widest(layout, limits, width, options)[key];
  return { ...layout, [key]: within(Math.round(value), limits[key][0], max) };
}

// The layout once `divider` is dragged to `x`, the pointer's distance from the window's left
// edge, in a window `width` px wide, with the map and file list open or not (`options`, as
// `fit`). The pointer holds the divider's centre: half a 10 px gap right of the file list (which
// starts after the 10 px left padding), on the map's right border, half a 10 px gap left of the
// tray. The tray is what lies right of the pointer, less the 10 px right padding and half a gap.
export function drag(layout, limits, divider, x, width, options = {}) {
  const filesOpen = options.filesOpen ?? true;
  const drawn = fit(layout, limits, width, options);
  const drawnSidebar = filesOpen ? drawn.sidebar : 0;
  const value = {
    files: x - RAIL_WIDTH - 15,
    // The map starts after the left padding + sidebar + gap when files are open, or after the
    // left gap when collapsed.
    map: x - RAIL_WIDTH - (filesOpen ? drawnSidebar + 20 : 10),
    tray: width - x - 15,
  }[divider];
  return moved(layout, limits, width, options, divider, value);
}

// The layout once a focused divider is moved by `delta` px with the arrow keys, in a window
// `width` px wide. The move starts from the drawn width.
export function step(layout, limits, divider, delta, width, options = {}) {
  const { key, sign } = DIVIDERS[divider];
  const drawn = fit(layout, limits, width, options);
  return moved(layout, limits, width, options, divider, drawn[key] + sign * delta);
}

// The layout with one pane back at its default width (a double-click on its divider).
export function reset(layout, defaults, divider) {
  const { key } = DIVIDERS[divider];
  return { ...layout, [key]: defaults[key] };
}

// A list pane's saved width (the Runs and Reviews views), `{ list }` in localStorage under
// `key`, or `defaults` when there is none or it cannot be read.
export function loadListLayout(key, defaults) {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return { ...defaults };
    const list = Number(JSON.parse(raw)?.list);
    return { list: Number.isFinite(list) ? list : defaults.list };
  } catch {
    return { ...defaults };
  }
}

export function saveListLayout(key, layout) {
  try {
    localStorage.setItem(key, JSON.stringify(layout));
  } catch {
    // Storage full or off (private mode): the width lasts until the page reloads.
  }
}

// The divider between a list pane and its detail inside `shell`, named `label`. The layout is
// the caller's: `drag(x, width)` sets it for the pointer `x` px from the shell's left edge,
// `step(delta, width)` for an arrow key's move, `reset()` for a double-click; `apply(width)`
// draws it (`width` the shell's, when known) and `save()` keeps it, once a move ends.
export function listDivider({ shell, label, drag, step, reset, apply, save }) {
  const divider = document.createElement("div");
  divider.className = "hub-divider";
  divider.setAttribute("role", "separator");
  divider.setAttribute("aria-orientation", "vertical");
  divider.setAttribute("aria-label", label);
  divider.tabIndex = 0;
  divider.title = "Drag to resize · double-click to reset";
  divider.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    divider.classList.add("active");
    document.body.classList.add("resizing");
    const rect = shell.getBoundingClientRect();
    let dragRaf = 0;
    let latestX = event.clientX;
    const onMove = (moveEvent) => {
      latestX = moveEvent.clientX;
      if (dragRaf) return;
      dragRaf = requestAnimationFrame(() => {
        dragRaf = 0;
        drag(latestX - rect.left, rect.width);
        apply(rect.width);
      });
    };
    const onUp = () => {
      if (dragRaf) {
        cancelAnimationFrame(dragRaf);
        dragRaf = 0;
        drag(latestX - rect.left, rect.width);
        apply(rect.width);
      }
      divider.classList.remove("active");
      document.body.classList.remove("resizing");
      save();
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("blur", onUp);
    };
    window.addEventListener("pointermove", onMove);
    // A drag also ends when the system takes the pointer or the window loses focus
    // (Cmd-Tab mid-drag), where no pointerup comes: otherwise the listeners and the
    // "resizing" state would stay, and the divider follow the mouse.
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("blur", onUp);
  });
  divider.addEventListener("dblclick", () => {
    reset();
    apply();
    save();
  });
  divider.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const by = event.shiftKey ? BIG_STEP : STEP;
    step(event.key === "ArrowRight" ? by : -by, shell.getBoundingClientRect().width);
    apply();
    save();
  });
  return divider;
}
