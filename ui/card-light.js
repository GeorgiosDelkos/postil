// What ties a card of the tray to its lines of the code: while the pointer or the keyboard is on
// the card, the card and its lines light up together. Nothing is drawn across the gap between
// them, and an idle window lights nothing. A note's card does (notes-margin.js), and a memory's
// (memory-tab.js).

// The most lines of one card that light up: a note on a whole long file lights what is drawn.
const MOST_LINES = 400;

// `codeEl` scrolls the code, whose rows are `.ln[data-line]`, 0-based, drawn anew as it scrolls.
// `name` is the class the lit card and its lit rows get (ui/app.css).
export function cardLight({ codeEl, name }) {
  // What is lit: `{ node, first, last }`, the card and its lines, or null.
  let shown = null;

  function unlight() {
    for (const lit of codeEl.querySelectorAll(`.ln.${name}`)) lit.classList.remove(name);
  }

  // Lights the rows of the card's lines that the code has drawn now.
  function light() {
    unlight();
    if (shown.first === null || !shown.node.isConnected) return;

    const end = Math.min(shown.last, shown.first + MOST_LINES);
    for (let line = shown.first; line <= end; line += 1) {
      codeEl.querySelector(`.ln[data-line="${line}"]`)?.classList.add(name);
    }
  }

  // The code drew rows anew, on a scroll or a change of the file: those are the ones lit. Made
  // at the first card lit.
  let redrawn = null;

  return {
    // Lights the card `node` and lines `first` to `last`, 0-based, or the card alone when
    // `first` is null.
    show(node, first, last = first) {
      if (shown?.node === node) return;

      shown?.node.classList.remove(name);
      shown = { node, first, last };
      node.classList.add(name);
      light();
      redrawn ??= new MutationObserver((changes) => {
        if (changes.some(({ addedNodes }) => addedNodes.length > 0)) light();
      });
      redrawn.observe(codeEl, { childList: true, subtree: true });
    },
    hide() {
      if (!shown) return;

      redrawn.disconnect();
      shown.node.classList.remove(name);
      shown = null;
      unlight();
    },
  };
}
