// Dragging a card of the board (board-view.js) over the columns it may be dropped on. The pointer
// is followed here and not left to the browser's own drag and drop, which the app's window may
// take for a file dropped on it.

import { el } from "./dom.js";
import { isStill } from "./motion.js";

// How far the pointer moves before a press is a drag, in px, and how near the board's edge it
// scrolls the columns, by how much at a time.
const SLOP = 6;
const EDGE = 40;
const NUDGE = 12;

// A copy of card `node` to move over the board, where `box` is: seen, and nothing else.
export function ghostOf(node, box) {
  const ghost = node.cloneNode(true);
  for (const part of [ghost, ...ghost.querySelectorAll("*")]) {
    delete part.dataset.focusKey;
    delete part.dataset.unifiedId;
  }
  ghost.classList.add("board-ghost");
  ghost.inert = true;
  ghost.setAttribute("aria-hidden", "true");
  Object.assign(ghost.style, {
    left: `${box.left}px`,
    top: `${box.top}px`,
    width: `${box.width}px`,
    height: `${box.height}px`,
  });

  return ghost;
}

// `columnsEl` holds the columns, whose `data-column` names each. `dropsOf(id)` is where the card
// `id` may be dropped (board-model.js), `onDrop(id, drop)` runs for one that was, and `onEnd()`
// after every drag, before that. The card in hand is drawn in `layer`.
export function cardDrag({ columnsEl, layer, dropsOf, onDrop, onEnd }) {
  // The card pressed, and once it moves far enough, what is drawn of it.
  let press = null;
  let drag = null;

  columnsEl.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || event.pointerType === "touch" || press) return;
    // Control and a click ask for the menu, which may keep the release to itself.
    if (event.ctrlKey) return;
    if (event.target.closest("a, button:not(.line-title)")) return;

    const node = event.target.closest(".board-card");
    if (!node) return;

    const id = node.dataset.unifiedId;
    press = { id, x: event.clientX, y: event.clientY, drops: dropsOf(id) };
    listen(window.addEventListener);
  });

  function listen(act) {
    act.call(window, "pointermove", follow);
    act.call(window, "pointerup", release);
    act.call(window, "pointercancel", cancel);
    act.call(window, "blur", callOff);
    act.call(window, "keydown", onKey, true);
    act.call(window, "selectstart", selectNothing);
  }

  // A press on a card moves it, and selects no text on the way.
  const selectNothing = (event) => event.preventDefault();

  // The card is looked for again: a redraw may have replaced the one that was pressed.
  const cardOf = (id) =>
    columnsEl.querySelector(`.board-card[data-unified-id="${CSS.escape(id)}"]`);

  function start() {
    const node = cardOf(press.id);
    if (!node) return false;

    const ghost = ghostOf(node, node.getBoundingClientRect());
    ghost.classList.add("is-held");
    const says = el("span", "board-says");
    says.hidden = true;
    ghost.append(says);
    layer.append(ghost);

    drag = { ghost, says, over: null };
    node.classList.add("is-lifted");
    columnsEl.classList.add("is-dragging");
    for (const column of columnsEl.children) {
      column.classList.toggle("takes-card", press.drops.has(column.dataset.column));
    }

    return true;
  }

  function follow(event) {
    // The button was let go where the page was not told.
    if (!(event.buttons & 1)) {
      cancel();

      return;
    }

    const dx = event.clientX - press.x;
    const dy = event.clientY - press.y;
    if (!drag && (Math.hypot(dx, dy) < SLOP || !start())) return;

    drag.ghost.style.translate = `${dx}px ${dy}px`;
    const box = columnsEl.getBoundingClientRect();
    if (event.clientX < box.left + EDGE) columnsEl.scrollLeft -= NUDGE;
    else if (event.clientX > box.right - EDGE) columnsEl.scrollLeft += NUDGE;

    drag.over = columnAt(event);
    for (const column of columnsEl.children) {
      column.classList.toggle("is-over", column === drag.over);
    }
    const drop = press.drops.get(drag.over?.dataset.column);
    drag.says.hidden = !drop;
    drag.says.textContent = drop?.says ?? "";
  }

  // The column under the pointer that takes the card, or null.
  function columnAt({ clientX, clientY }) {
    const isIn = (box) =>
      clientX >= box.left && clientX <= box.right && clientY >= box.top && clientY <= box.bottom;
    const over = [...columnsEl.children].find((column) => isIn(column.getBoundingClientRect()));

    return over?.classList.contains("takes-card") ? over : null;
  }

  function release() {
    if (!drag) {
      end();

      return;
    }

    swallowClick();
    const { id, drops } = press;
    const drop = drops.get(drag.over?.dataset.column);
    if (!drop) {
      cancel();

      return;
    }

    drag.ghost.remove();
    end();
    onDrop(id, drop);
  }

  // The click that ends a drag opens nothing. It comes before the next task, if it comes.
  function swallowClick() {
    const swallow = (event) => {
      event.stopPropagation();
      event.preventDefault();
    };
    window.addEventListener("click", swallow, { capture: true, once: true });
    setTimeout(() => window.removeEventListener("click", swallow, true));
  }

  // Ends a drag with the button still down: letting go of it later is no click on the card. A
  // new press says that it was let go unseen.
  function callOff() {
    if (drag) {
      const over = new AbortController();
      const { signal } = over;
      const letGo = () => {
        over.abort();
        swallowClick();
      };
      window.addEventListener("pointerup", letGo, { capture: true, signal });
      window.addEventListener("pointerdown", () => over.abort(), { capture: true, signal });
    }

    cancel();
  }

  // The card goes back to its place.
  function cancel() {
    const ghost = drag?.ghost;
    if (ghost) {
      drag.says.remove();
      const back = ghost.animate(
        { translate: [ghost.style.translate, "0 0"] },
        { duration: isStill() ? 0 : 220, easing: "cubic-bezier(0.2, 0.8, 0.2, 1)" },
      );
      const done = () => ghost.remove();
      back.finished.then(done, done);
    }

    end();
  }

  function onKey(event) {
    if (!drag || event.key !== "Escape") return;

    event.preventDefault();
    event.stopPropagation();
    callOff();
  }

  function end() {
    if (!press) return;

    listen(window.removeEventListener);
    const wasDrag = Boolean(drag);
    const { id } = press;
    press = null;
    drag = null;
    if (!wasDrag) return;

    cardOf(id)?.classList.remove("is-lifted");
    columnsEl.classList.remove("is-dragging");
    for (const column of columnsEl.children) column.classList.remove("takes-card", "is-over");
    onEnd();
  }

  return { isOn: () => drag !== null, cancel };
}
