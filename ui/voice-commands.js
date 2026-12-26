// Does what a voice command says (docs/review-assist.md, "Voice commands"): `voice.js` reads the
// words, and the views do the rest.

import { rank } from "./fuzzy.js";
import { hasBeforeSnapshot, isAsk, isOpen } from "./run.js";
import { showToast } from "./toast.js";
import { command } from "./voice.js";

// The views are the page's own (app.js). `isProjectInView()` is whether the open project's
// workspace (code, changes or map) is on screen, and not the Hub or the projects. Returns
// `run(transcript)`, which does what was said.
export function voiceCommands({
  state,
  isProjectInView,
  code,
  changes,
  files,
  tray,
  runs,
  noteDetail,
  showCode,
  showMap,
  showFiles,
  showChangesAt,
  leaveFocus,
}) {
  function context() {
    const projectOpen = isProjectInView();
    const dialogOpen = Boolean(document.querySelector("dialog[open]"));
    const latestRun = projectOpen ? runs.run() : null;
    const canSend = projectOpen && state.notes.some((note) => isOpen(note) && !isAsk(note));
    const changesOpen = projectOpen && changes.isOpen();
    const hasTarget = projectOpen
      ? changesOpen
        ? Boolean(changes.currentTarget())
        : Boolean(state.selection && !state.composer)
      : false;

    return {
      projectOpen,
      dialogOpen,
      changesOpen,
      hasChanges: hasBeforeSnapshot(latestRun),
      hasTarget,
      composerOpen: projectOpen && Boolean(state.composer),
      noteDialogOpen: noteDetail.canResolve(),
      sendOpen: projectOpen && Boolean(state.send),
      canSend,
      liveRun: projectOpen && runs.live(),
    };
  }

  async function run(transcript) {
    const trimmed = transcript.trim();
    if (!trimmed) return;

    const cmd = command(trimmed, context());
    if (!cmd) {
      showToast(`Not a command: "${trimmed}"`);

      return;
    }

    if (cmd.type === "noop") {
      showToast(cmd.reason);

      return;
    }

    showToast(cmd.label);
    switch (cmd.type) {
      case "next":
        if (!changes.step(1)) showToast("Already at the last step.");
        break;
      case "previous":
        if (!changes.step(-1)) showToast("Already at the first step.");
        break;
      case "note":
      case "ask":
        await write(cmd.type === "ask" ? "ask" : "change", cmd.text);
        break;
      case "save":
        code.closeComposer({ save: true });
        break;
      case "open":
        await openNamed(cmd.query);
        break;
      case "goto":
        if (!changes.close()) break;

        tray.closeSend();
        showCode();
        await code.jumpToName(cmd.name);
        break;
      case "show-map":
        showMap();
        break;
      case "show-code":
        if (!changes.close()) break;

        tray.closeSend();
        showCode();
        break;
      case "show-changes": {
        const latest = runs.run();
        if (latest) showChangesAt(latest.id, latest.id, null);
        break;
      }
      case "resolve":
        if (!noteDetail.resolveOpen()) showToast("Nothing to resolve.");
        break;
      case "send":
        if (cmd.confirm) tray.sendNotes();
        else tray.openSend();
        break;
      case "stop": {
        // Its button asks once more, in the Run tab, which may not be on screen.
        const asked = runs.stop();
        if (asked) showToast(`Say stop again to stop ${asked}.`);
        break;
      }
      default:
        break;
    }
  }

  // Opens the composer with what was said on the selected lines, or on the change picked in the
  // changes view, in its file, or as a comment to the agent that made it.
  async function write(intent, text) {
    if (!changes.isOpen()) {
      code.openComposer(undefined, { intent, text });

      return;
    }

    const target = changes.currentTarget();
    if (!target) {
      showToast("Nothing selected.");

      return;
    }

    if (changes.writeComment(text) || !changes.close()) return;
    if (state.file?.path !== target.path && !(await code.openFile(target.path))) return;

    const line = Math.max(0, target.line - 1);
    code.openComposer({ start: line, end: line }, { intent, text });
  }

  // Opens the file `query` names, or lists those it may name.
  async function openNamed(query) {
    const matches = rank(query, state.repo.files, 20);
    if (matches.length === 0) {
      showToast(`No file matching "${query}".`);
    } else if (matches.length === 1) {
      showCode();
      await code.openFile(matches[0].path);
    } else {
      leaveFocus();
      showFiles();
      files.findFiles(query);
    }
  }

  return run;
}
