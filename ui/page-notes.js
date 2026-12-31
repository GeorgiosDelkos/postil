// The page's copy of the notes (`state.notes`): read again whenever they may have changed, and
// changed through the Rust process, which owns them (`api/notes`) and answers with all of them.

import { fetchFromCommit } from "./first-commit.js";
import { noteMarks } from "./note-place.js";
import { isAsk, sentIn, workDeletedWith } from "./run.js";
import { showError } from "./toast.js";

// `state` is the page's state, `lineCount()` the open file's lines, and `runs()` the runs (it is
// built after the notes). `redraw()` draws again everything that shows the notes, and
// `drawFailure()` what says they could not be read.
export function pageNotes({ state, lineCount, runs, redraw, drawFailure }) {
  // The reply to `api/notes`: { ok, body }, the body the notes or the reason they failed.
  // Every read of the notes is numbered as it is asked for, and a change's reply as it arrives
  // (`noteChange`); one older than a reply already shown is dropped: a run's updates read the
  // notes again and again, and an older file must not be painted over a newer one.
  let notesAsked = 0;
  let notesShown = 0;

  async function fetchNotes() {
    const number = ++notesAsked;
    const response = await fetch("api/notes");
    const body = response.ok ? (await response.json()).notes : await response.text();

    return { ok: response.ok, body, number };
  }

  // Takes a reply of `fetchNotes`. A failure (an unreadable review file) is kept in
  // `state.notesError`, which the tray shows until a read succeeds; `state.notes` stays.
  function applyNotes(reply) {
    if (reply.number < notesShown) return false;

    notesShown = reply.number;
    if (reply.ok) state.notes = reply.body;
    state.notesError = reply.ok ? null : reply.body;

    return reply.ok;
  }

  async function loadNotes() {
    if (applyNotes(await fetchNotes())) redraw();
    else drawFailure();
  }

  // Sends a change whose reply holds every note (`send` makes the request), and draws them.
  // Numbered as its reply arrives, not as it is sent: a read asked meanwhile may be answered
  // first, by another of the page's workers, from before the change was written, and numbered
  // later it would drop the change's own reply, the note shown as it was. A read answered after
  // this reply that held something newer is dropped instead; the next read shows it. Resolves
  // to `{ ok: true, taken }`, `taken` whether its notes were drawn, or to `{ ok: false, text }`
  // with the refusal.
  async function noteChange(send) {
    const response = await send();
    if (!response.ok) return { ok: false, text: await response.text() };

    const { notes } = await response.json();
    const number = ++notesAsked;

    return { ok: true, taken: applyNotes({ ok: true, body: notes, number }) };
  }

  // Sends a change of the notes to `route` and draws them. Resolves to null once it is made, or to
  // the reason it was refused.
  async function sendChange(route, init, send = fetch) {
    const outcome = await noteChange(() => send(route, init));
    if (!outcome.ok) return outcome.text;
    if (outcome.taken) redraw();

    return null;
  }

  // Stores the new note `draft`; resolves as `sendChange` does.
  const saveNote = (draft) =>
    sendChange("api/notes", { method: "POST", body: JSON.stringify(draft) });

  // Rebuilds the lookups derived from `state.notes`. Lost notes are counted but not drawn on the
  // code: their lines no longer hold their text.
  function indexNotes() {
    state.noteCountByPath = new Map();
    for (const note of state.notes) {
      state.noteCountByPath.set(note.path, (state.noteCountByPath.get(note.path) ?? 0) + 1);
    }

    state.noteMarkByLine = noteMarks(state.notes, state.file?.path, lineCount());
    state.noteByLine = new Map();
    for (const [line, mark] of state.noteMarkByLine) {
      state.noteByLine.set(line, mark.note);
    }
  }

  // Asks `body` about the whole file or folder at `path` (`target` "file" or "folder") of the
  // default agent (src/run.rs, `Runner::ask`), and draws the notes the reply holds, the ask
  // among them. Resolves to null when asked, or the reason it was refused: nothing is saved then.
  async function askAboutPath(path, target, body) {
    const asked = { method: "POST", body: JSON.stringify({ note: { path, target, body } }) };
    const refusal = await sendChange("api/run/ask", asked, fetchFromCommit);
    if (refusal === null) await runs().sync();

    return refusal;
  }

  // Makes a change note of the ask `ask`, on what it asks about, with its text, from its
  // answer's dialog: the ask stays as it is (docs/review-assist.md, "Ask without changing").
  // Lines no longer in the file make a note on the whole file. Resolves as `saveNote` does.
  function noteFromAsk(ask) {
    const { path, body } = ask;
    if (ask.target === "lines" && ask.anchor === "found") {
      return saveNote({ path, lines: ask.lines, snippet: ask.snippet, body });
    }

    return saveNote({ path, target: ask.target === "folder" ? "folder" : "file", body });
  }

  // The work that goes with `note` when it is deleted (run.js, `workDeletedWith`), by the threads
  // read so far: asking for each here would read one per card drawn.
  function workGoingWith(note) {
    const run = sentIn(note);

    return workDeletedWith(note, state.notes, {
      thread: runs().knownThreads()[run],
      sent: runs()
        .knownViews()
        .find((view) => view.id === run)?.notes,
      live: runs().threadLive(run),
    });
  }

  // Deletes the note, and with it every run none of whose notes is left (src/run.rs,
  // `delete_runs_without_notes`): the runs read before are dropped and the latest is fetched again.
  async function deleteNote(note, withWork) {
    const work = withWork ? "&work=1" : "";
    const refusal = await sendChange(`api/notes?id=${encodeURIComponent(note.id)}${work}`, {
      method: "DELETE",
    });
    if (refusal !== null) {
      // A run log that could not be removed: the note may be gone all the same.
      showError(refusal);
      await loadNotes();
    }

    await runs().reload();
  }

  // Saves a note's new text, and draws the notes the reply holds. Resolves to whether it was
  // saved; a refusal is shown, and the editor stays open with the text.
  async function editNote(note, body) {
    const refusal = await sendChange(`api/notes?id=${encodeURIComponent(note.id)}`, {
      method: "PATCH",
      body: JSON.stringify({ body }),
    });
    if (refusal !== null) showError(refusal);

    return refusal === null;
  }

  // Resolves or reopens a note (`action` is the route's last part, src/site.rs), and draws
  // the notes the reply holds.
  async function changeNote(action, note) {
    const route = `api/notes/${action}?id=${encodeURIComponent(note.id)}`;
    const refusal = await sendChange(route, { method: "POST" });
    if (refusal !== null) {
      showError(refusal);
      await loadNotes();

      return;
    }

    // Resolving an ask ended its thread (src/run.rs, `Runner::end_ask`): the thread the run
    // dialog holds is read again, or it would offer Discard on a thread already ended.
    if (action === "resolve" && isAsk(note)) {
      runs().forget();
      await runs().sync();
    }
  }

  return {
    fetchNotes,
    applyNotes,
    loadNotes,
    indexNotes,
    noteChange,
    saveNote,
    askAboutPath,
    noteFromAsk,
    workGoingWith,
    deleteNote,
    editNote,
    changeNote,
  };
}
