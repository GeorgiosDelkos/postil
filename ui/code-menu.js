// The menu a right-click on the code opens.

import { showToast } from "./toast.js";
import { uiIcon } from "./ui-icons.js";

// Right-click on the code opens actions for the selected lines. A click outside the
// selection first selects the clicked line, as editors move the cursor there.
export function codeMenu({
  state,
  rowsEl,
  menu,
  lineOfEvent,
  selectedRange,
  redecorateRows,
  selectedCodeText,
  linesText,
  copyText,
  openComposer,
  nameAtPoint,
  goToDefinition,
  traceFromHere,
  deleteNote,
  workDeletedWith,
}) {
  rowsEl.addEventListener("contextmenu", (event) => {
    const line = lineOfEvent(event);
    if (line === null || !state.file) return;

    event.preventDefault();

    const range = selectedRange();
    if (!range || line < range.start || line > range.end) {
      window.getSelection().removeAllRanges();
      state.selection = { anchor: line, head: line };
      redecorateRows();
    }

    const name = state.file.definitions ? nameAtPoint(event.clientX, event.clientY) : null;
    menu.open(event.clientX, event.clientY, codeActions(line, name));
  });

  let armedDeleteNoteId = null;
  let armedDeleteTimer = null;

  function clearArmedDeleteNote() {
    armedDeleteNoteId = null;
    if (armedDeleteTimer !== null) {
      clearTimeout(armedDeleteTimer);
      armedDeleteTimer = null;
    }
  }

  function armDeleteNote(id) {
    clearArmedDeleteNote();
    armedDeleteNoteId = id;
    armedDeleteTimer = setTimeout(() => {
      armedDeleteNoteId = null;
      armedDeleteTimer = null;
    }, 5000);
  }

  // The actions for the selected lines; `line` is the one right-clicked, for its note, and
  // `name` the name right-clicked, `{ name, line }`, or null when the click was on none.
  function codeActions(line, name) {
    const range = selectedRange();
    const first = range.start + 1;
    const last = range.end + 1;
    const reference = `${state.file.path}:${first === last ? first : `${first}-${last}`}`;

    // The text selection when there is one inside the code, else the whole selected lines.
    const text = selectedCodeText() ?? linesText(range);
    // `matches` is the action's own key, which works while the menu is open, as it is shown.
    const actions = [
      {
        label: "Add Note",
        icon: uiIcon("note"),
        key: "C",
        matches: (event) => event.key === "c" && !event.metaKey,
        run: () => openComposer(range),
        disabled: Boolean(state.composer),
      },
      {
        label: "Ask",
        icon: uiIcon("ask"),
        key: "Q",
        matches: (event) => event.key === "q" && !event.metaKey,
        run: () => openComposer(range, { intent: "ask" }),
        disabled: Boolean(state.composer),
      },
      {
        label: "Copy",
        icon: uiIcon("copy"),
        key: "⌘C",
        matches: (event) => event.key === "c" && event.metaKey,
        run: () => copyText(text),
      },
      {
        label: "Copy Reference",
        icon: uiIcon("copy"),
        detail: reference,
        run: () => copyText(reference),
      },
      // From the file, not its lines: a flow starts at a node or a path
      // (src/analysis/prompt.rs, `subject`).
      {
        label: "Trace from Here",
        icon: uiIcon("route"),
        detail: state.file.path,
        run: () => traceFromHere(state.file.path),
      },
    ];
    if (name) {
      actions.push({
        label: "Go to Definition",
        icon: uiIcon("arrowRight"),
        detail: name.name,
        run: () => goToDefinition(name.name, name.line),
      });
    }

    const note = state.noteByLine.get(line);
    if (note) {
      // Require a second click within 5s before deleting from the context menu.
      const armed = armedDeleteNoteId === note.id;
      const work = workDeletedWith(note);
      const what = `Note ${note.id}${work && ` and ${work}`}`;
      actions.push({
        label: armed ? `Confirm Delete ${what}` : `Delete ${what}`,
        icon: uiIcon("trash"),
        separated: true,
        run: () => {
          if (armedDeleteNoteId === note.id) {
            clearArmedDeleteNote();
            deleteNote(note, Boolean(work));
          } else {
            armDeleteNote(note.id);
            showToast(`Right-click and choose "Confirm Delete ${what}" to delete.`);
          }
        },
      });
    }

    actions.push({
      label: "Open in Editor",
      icon: uiIcon("externalLink"),
      separated: true,
      run: async () => {
        const res = await fetch("api/open-editor", {
          method: "POST",
          body: JSON.stringify({ path: state.file.path, line: first }),
        });
        if (!res.ok) throw new Error(await res.text());
      },
    });

    return actions;
  }
}
