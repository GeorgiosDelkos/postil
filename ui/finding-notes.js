// The notes made of what a review found: one by one, or all at once for a run that fixes them.

import { errorText } from "./dom.js";
import { asksStill, findingDrafts, fullPlace, lineText, openNoteLike } from "./note-place.js";
import { showToast } from "./toast.js";

// The text of the line `finding` names as its file reads now, or null: it names none, or the
// file could not be read, and the note goes on the file.
async function lineNow({ path, line }) {
  if (!path || !line || line < 1) return null;

  try {
    const response = await fetch(`api/file?path=${encodeURIComponent(path)}`);
    if (!response.ok) return null;

    const tokens = (await response.json()).lines?.[line - 1];

    return tokens === undefined ? null : lineText(tokens);
  } catch {
    return null;
  }
}

// `saveNote(draft)` stores a note (page-notes.js), and `runs` starts the run that fixes them.
export function findingNotes({ state, saveNote, runs }) {
  // The note each finding was saved as in this window, by the finding's place and text.
  const noteIds = new Map();

  // Saves `finding` as a note: on its line as the file reads now, else on its file, and on the
  // whole repository when it names no file. One saved before is used again while it still asks for
  // the same on code that is there: a fix run that failed to start is asked for once more with the
  // same findings.
  async function saveNoteForFinding(finding) {
    const fix = finding.fix ? `\n\nSuggested fix: ${finding.fix}` : "";
    const body = `${finding.text}${fix}`;
    const snippet = await lineNow(finding);
    const { onLine, onFile } = findingDrafts(finding, body);
    let draft;
    if (snippet !== null) {
      const lines = { start: finding.line, end: finding.line };
      draft = { ...onLine, lines, snippet };
    } else if (finding.path) {
      draft = onFile;
    } else {
      draft = { path: "", target: "folder", body };
    }

    // The file may have changed since, and moved the note with its lines, or have lost the
    // finding's line: known by its id then, on a line or on the file.
    const key = JSON.stringify([finding.path ?? null, finding.line ?? null, body]);
    const known = state.notes.filter((note) => note.id === noteIds.get(key));
    const forms = finding.path ? [onLine, onFile] : [draft];
    const saved =
      known.find((note) => forms.some((form) => asksStill(note, form))) ??
      openNoteLike(state.notes, draft);
    if (saved) return { err: null, id: saved.id, place: fullPlace(saved), had: true };

    const before = new Set(state.notes.map((note) => note.id));
    try {
      const refusal = await saveNote(draft);
      if (refusal !== null) return { err: refusal || "The note was not saved.", id: null };
    } catch (error) {
      return { err: `The note may not have been saved: ${errorText(error)}`, id: null };
    }

    const made = state.notes.findLast((note) => !before.has(note.id));
    if (made) noteIds.set(key, made.id);

    return { err: null, id: made?.id ?? null, place: fullPlace({ target: "lines", ...draft }) };
  }

  async function createNoteFromFinding(finding) {
    const { err, place, had } = await saveNoteForFinding(finding);
    if (!err) showToast(had ? `Already a note on ${place}` : `Created note on ${place}`);
    return err;
  }

  async function fixFindingsWithNewRun(findings) {
    if (!findings?.length) return "No findings selected.";
    if (!state.projectOpen) return "Open the project to send findings for a fix.";
    if (runs.full()) return "All run slots are busy right now. Wait for a run to finish.";

    const createdIds = [];
    for (const finding of findings) {
      const { err, id } = await saveNoteForFinding(finding);
      if (err) return err;
      if (id && !createdIds.includes(id)) createdIds.push(id);
    }

    if (createdIds.length === 0) return "Could not create notes for the selected findings.";

    try {
      await runs.post("api/run", { notes: createdIds });
    } catch (error) {
      return errorText(error);
    }

    showToast(
      createdIds.length === 1
        ? "Started fix run for 1 finding."
        : `Started fix run for ${createdIds.length} findings.`,
    );

    return null;
  }

  return { createNoteFromFinding, fixFindingsWithNewRun };
}
