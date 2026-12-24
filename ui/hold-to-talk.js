// Hold-to-talk (docs/review-assist.md, "Voice commands").
//
// Right Option (`AltRight`), confirmed by the owner on 2026-11-27: starts after held 200 ms
// with no other key, so typing an accented character with Option is never mistaken for a
// command. Inside a text box it dictates there (10.2); anywhere else what is said is matched
// against the fixed grammar in `ui/voice.js`.

import {
  getDictationContext,
  isBoxDictating,
  startDictationFor,
  stopActiveDictation,
} from "./dictation.js";
import { showError, showToast } from "./toast.js";

const HOLD_CODE = "AltRight";
const HOLD_DELAY_MS = 200;

// Listens to the key. `boxOptions(box)` is what dictating into text box `box` takes
// (dictation.js, `startDictationFor`), and `runCommand(transcript)` does what was said elsewhere.
export function holdToTalk({ boxOptions, runCommand }) {
  let holdTimer = null;
  // What the key held down does: "box", "command", or null.
  let mode = null;
  // The command being listened to, `{ transcript, unsubscribe }`, or null.
  let session = null;

  function startSession() {
    const bridge = window.postil?.dictation;
    if (!bridge) return;

    if (session) {
      // Cleanly cancel any previous stopping session before starting a new one so listeners never
      // leak.
      session.unsubscribe();
      session = null;
      bridge.cancel();
    }

    const started = { transcript: "", unsubscribe: null };
    session = started;
    started.unsubscribe = bridge.subscribe((event) => {
      if (session === started) follow(event);
    });
    const context = getDictationContext();
    bridge.start(context.length > 0 ? { context } : undefined);
  }

  // Follows the native side's `event` (src/dictation.rs) for the command listened to.
  function follow(event) {
    if (event.type === "transcript") {
      session.transcript = event.text ?? "";
      if (event.isFinal) endSession();
    } else if (event.type === "error") {
      if (event.message) showError(event.message);
      endSession({ execute: false });
    } else if (event.type === "state") {
      if (event.state === "listening") {
        showToast("Listening…");
      } else if (event.state === "denied" || event.state === "restricted") {
        if (event.message) showError(event.message);
        endSession({ execute: false });
      } else if (event.state === "idle") {
        endSession();
      }
    }
  }

  // Ends the command listened to, and does what was said but for `execute` false.
  function endSession({ execute = true } = {}) {
    const { transcript, unsubscribe } = session;
    session = null;
    unsubscribe();
    if (mode === "command") mode = null;
    if (execute) void runCommand(transcript);
  }

  function cancelHold() {
    clearTimeout(holdTimer);
    holdTimer = null;
  }

  function startTalk() {
    holdTimer = null;
    const focused = document.activeElement;
    const inTextInput = focused?.matches(
      "textarea, input[type='text'], input:not([type]), [contenteditable]",
    );
    if (inTextInput) {
      if (startDictationFor(focused, boxOptions(focused))) mode = "box";
    } else if (!isBoxDictating()) {
      mode = "command";
      startSession();
    }
  }

  function endTalk() {
    cancelHold();
    const ended = mode;
    mode = null;
    if (ended === "box") stopActiveDictation();
    else if (ended === "command") window.postil?.dictation?.stop();
  }

  window.addEventListener("keydown", (event) => {
    if (event.code !== HOLD_CODE) {
      // Any other key while waiting for the 200 ms hold cancels it (e.g. Option + letter for
      // accents).
      cancelHold();
    } else if (!event.repeat && holdTimer === null && mode === null) {
      holdTimer = setTimeout(startTalk, HOLD_DELAY_MS);
    }
  });

  window.addEventListener("keyup", (event) => {
    if (event.code === HOLD_CODE) endTalk();
  });

  window.addEventListener("blur", endTalk);
}
