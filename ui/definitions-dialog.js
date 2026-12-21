// The list a name with several definitions opens: one line each, nearest first (as
// `GET api/definitions` ranks them), its `path:line` and its kind, in the box Cmd-K finds things
// with.

import { countLine } from "./definitions.js";
import { palette } from "./palette.js";

// `dialogEl` is the `<dialog>`.
export function definitionsDialog(dialogEl) {
  let found = [];

  // Resolves the open list's promise; null while none is open.
  let settle = null;
  const list = palette({
    dialogEl,
    entries: () => found,
    limit: Infinity,
    onClose: () => finish(null),
  });

  function finish(definition) {
    const done = settle;
    settle = null;
    done?.(definition);
  }

  // Lists `definitions` of `name`, `total` in all, and resolves to the one picked, or null
  // when the list is closed without a pick.
  function open(name, definitions, total) {
    found = definitions.map((definition) => ({
      id: `${definition.path}:${definition.line}`,
      icon: "code",
      label: `${definition.path}:${definition.line}`,
      tag: definition.kind,
      pick: () => finish(definition),
    }));
    return new Promise((resolve) => {
      settle = resolve;
      list.open({ label: `${name}: ${countLine(definitions.length, total)}` });
    });
  }

  return { open };
}
