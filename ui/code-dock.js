// The dock of Code and Map: its tools at the left, the way to anything in the middle, and at
// the right Send, or what waits for the engineer when there is nothing to send.

import { iconButton } from "./cockpit-parts.js";
import { $, keepFocus } from "./dom.js";

// `view()` says what is on screen: `{ send, preview, map, mapOpen, trace, refresh, changed, file,
// beside }`, `map` being the map alone, `mapOpen` the map beside the code and `beside` whether it
// is to stand there where there is room. `actions` runs the tools. The Send button itself is the
// notes' (notes-tray.js).
export function codeDock({ view, actions, findButton, nextButton, nextKey }) {
  const dockEl = $("code-dock");
  const toolsEl = $("code-dock-tools");
  const nextEl = $("code-dock-next");
  $("code-dock-field").replaceChildren(findButton());
  let drawnTools = null;
  let drawnNext = null;

  function tools(now) {
    const tool = (key, icon, label, options = {}) =>
      iconButton(icon, label, () => actions[key](), { key: `code-dock:${key}`, ...options });
    if (now.send) {
      return [
        tool("cancel", "close", "Not now (Esc)"),
        tool("preview", "eye", "What the agent receives", { pressed: now.preview }),
      ];
    }

    // Alone though it is to stand beside the code: the window has no room for both.
    const tight = now.map && now.beside;
    const besideLabel = now.map ? "Beside the code" : "The map in a view of its own";
    const beside = () =>
      tool("beside", "panelRight", tight ? "Beside the code, in a wider window" : besideLabel, {
        pressed: now.beside,
        disabled: tight,
      });
    if (now.map) {
      return [
        tool("trace", "route", "Trace a flow", { disabled: !now.trace }),
        tool("fit", "fit", "Fit the map (0)", { disabled: !now.trace }),
        ...(now.refresh
          ? [tool("refresh", "refresh", now.refresh.label, { disabled: now.refresh.disabled })]
          : []),
        beside(),
      ];
    }

    return [
      tool("note", "note", "Note on these lines, or on the file (C)", { disabled: !now.file }),
      tool("ask", "ask", "Ask about these lines, or the file (Q)", { disabled: !now.file }),
      tool("diff", "diff", now.changed ? "What is not committed yet" : "All is committed", {
        disabled: !now.changed,
      }),
      ...(now.mapOpen ? [beside()] : []),
    ];
  }

  function draw() {
    const now = view();
    const key = JSON.stringify(now);
    if (key !== drawnTools) {
      drawnTools = key;
      keepFocus(dockEl, () => toolsEl.replaceChildren(...tools(now)));
    }

    // Send has the place while there is something to send.
    const next = $("send-bar").hidden ? JSON.stringify(nextKey()) : null;
    if (next === drawnNext) return;

    drawnNext = next;
    nextEl.hidden = next === null;
    keepFocus(dockEl, () => nextEl.replaceChildren(...(next === null ? [] : [nextButton()])));
  }

  return { draw };
}
