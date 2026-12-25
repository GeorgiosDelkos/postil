// Dictation widget attached to Postil's text boxes (docs/review-assist.md, "Dictation").
//
// `insertion` and `sliceDelta` are pure so `ui/dictation.test.js` tests them without a browser.
// One module-level active controller ensures at most one text box records at a time (handing
// off cleanly after the previous box reaches `idle`), and `startDictationFor(input)` lets
// hold-to-talk (step 10.3) dictate into whichever box is focused.

import { el, plainButton } from "./dom.js";
import { showError } from "./toast.js";

const EDGE_PUNCT = /^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu;

function normalizeWord(word) {
  return word.replace(EDGE_PUNCT, "").toLowerCase();
}

// Replaces `range` (`{ start, end }`) inside `text` with `partial`, preserving surrounding text
// and returning the updated string and the new active partial range.
export function insertion(text, range, partial) {
  const start = Math.max(0, Math.min(text.length, range.start));
  const end = Math.max(start, Math.min(text.length, range.end));
  const insert = partial ?? "";

  return {
    text: text.slice(0, start) + insert + text.slice(end),
    range: { start, end: start + insert.length },
  };
}

// Given a full cumulative `transcript` from a live dictation session and the `committed` prefix
// already locked in (because the engineer typed or moved the caret mid-partial), returns only
// the newly spoken suffix after `committed`.
export function sliceDelta(transcript, committed) {
  if (!committed) return transcript;

  if (transcript.startsWith(committed)) {
    const rest = transcript.slice(committed.length);
    // Require a word boundary after `committed` so "test" does not match inside "testing".
    if (rest === "" || /^[\s.,!?;:)\]}"'-]/.test(rest)) {
      return rest.replace(/^[\s.,!?;:]+/, "");
    }
  }

  const cWords = committed.trim().split(/\s+/).filter(Boolean);
  const tWords = transcript.trim().split(/\s+/).filter(Boolean);
  let matched = 0;
  while (matched < cWords.length && matched < tWords.length) {
    const cw = normalizeWord(cWords[matched]);
    const tw = normalizeWord(tWords[matched]);
    if (!cw || cw !== tw) break;

    matched += 1;
  }

  return tWords.slice(matched).join(" ");
}

// What was changed in a box between `before` and `after`, which left the caret at `caret`: from
// `start`, `removed` characters gave way to `added`.
export function editBetween(before, after, caret) {
  const shorter = Math.min(before.length, after.length);
  const most = Math.min(shorter, after.length - caret);
  let tail = 0;
  while (tail < most && before.at(-1 - tail) === after.at(-1 - tail)) tail += 1;

  let start = 0;
  while (start < shorter - tail && before[start] === after[start]) start += 1;

  return {
    start,
    removed: before.length - tail - start,
    added: after.length - tail - start,
  };
}

// Optional callback set by `ui/app.js` returning contextual vocabulary strings (open file name,
// diagram node labels) for `SFSpeechRecognitionRequest.contextualStrings`.
let contextProvider = () => [];

export function setDictationContext(fn) {
  contextProvider = typeof fn === "function" ? fn : () => [];
}

export function getDictationContext() {
  return contextProvider();
}

// Registry of attached inputs -> their widget controller, so hold-to-talk can start dictation
// inside whichever text box currently has focus.
const attached = new WeakMap();

// The single widget currently recording (starting, listening, or stopping), or null.
let active = null;
// A second widget waiting for `active` to reach `idle` before starting cleanly, with the
// options it was started with: `{ controller, options }`.
let pendingStart = null;

// Starts dictation in `input` if a widget is attached to it. Returns true if started or already
// active on that input. Optional `onFinal(text)` sees the final utterance, and returns what to do
// in place of writing it, or null. That runs once the words not final yet are out of the box, so
// the composer's spoken "save" (step 10.3) does not save itself as part of the note.
export function startDictationFor(input, options) {
  const widget = input ? attached.get(input) : null;
  if (!widget) return false;

  widget.start(options);

  return true;
}

// Stops dictation if a text box widget is currently recording. Returns true if one was active.
export function stopActiveDictation() {
  pendingStart = null;
  if (!active) return false;

  active.stop();

  return true;
}

// Whether a text box widget currently owns the dictation session.
export function isBoxDictating() {
  return active !== null;
}

// Attaches a dictation button + level meter to `input` (a `<textarea>` or text `<input>`).
// Returns `{ button, start, stop, cancel }` so the caller can place `button` in its action bar.
export function attachDictation(input, { onError = showError } = {}) {
  const button = plainButton("button dictation-btn");
  button.setAttribute("aria-label", "Dictate");
  button.setAttribute("aria-pressed", "false");
  button.title = "Dictate (on-device)";

  const mic = buildMicIcon();
  const meter = el("span", "dictation-meter");
  meter.setAttribute("aria-hidden", "true");
  button.append(mic, meter);

  let state = "idle";
  let range = null;
  // What was selected where the words go, which the first of them replace.
  let replaced = "";
  let hasPartial = false;
  let lastTranscript = "";
  let committedPrefix = "";
  // The words of this utterance the engineer typed after or moved on from, `{ start, text,
  // replaced }` each, taken back when the whole utterance turns out to be a command; and the
  // box's text as they are placed in it.
  let committed = [];
  let seen = "";
  let writing = false;
  let composing = false;
  let pendingEvent = null;

  // The last words, kept across `cleanup()`, as is the utterance they end, if `isFinal` and
  // `state: "idle"` arrive during IME composition.
  let deferredFinal = null;
  let finalInterceptor = null;

  // What a start took and `cleanup` lets go of: the bridge's events, the dialog's close, and the
  // watch on the page.
  const releases = [];

  function setVisual(nextState) {
    state = nextState;
    const recording = ["starting", "listening", "stopping"].includes(nextState);
    button.setAttribute("aria-pressed", String(recording));
    button.classList.toggle("recording", recording);
    button.classList.toggle("stopping", nextState === "stopping");
    if (!recording) meter.style.removeProperty("--level");
  }

  // Where the caret is, or what is selected.
  function caret() {
    const start = input.selectionStart ?? input.value.length;
    return { start, end: input.selectionEnd ?? start };
  }

  // Whether the caret is elsewhere than at the end of `range`, where writing leaves it.
  const caretMoved = () => input.selectionStart !== range.end || input.selectionEnd !== range.end;

  // The text of `at` as it was before the words of this utterance committed inside it.
  function withoutCommitted(at) {
    let text = seen.slice(at.start, at.end);
    const inside = committed.filter(
      (words) => words.start >= at.start && words.start + words.text.length <= at.end,
    );
    for (const words of inside.toSorted((a, b) => b.start - a.start)) {
      const start = words.start - at.start;
      text = text.slice(0, start) + words.replaced + text.slice(start + words.text.length);
    }

    return text;
  }

  // The next words go to the caret, over what is selected there.
  function aimAtCaret() {
    range = caret();
    seen = input.value;
    replaced = withoutCommitted(range);
    hasPartial = false;
  }

  // Forgets the utterance: the next words begin a new one, at the caret.
  function forgetUtterance() {
    range = null;
    hasPartial = false;
    lastTranscript = "";
    committedPrefix = "";
    committed = [];
  }

  // Moves the committed words with a change of the box (`editBetween`); one that changes them
  // makes them the engineer's own.
  function moveCommitted({ start, removed, added }) {
    if (removed === 0 && added === 0) return;

    committed = committed.flatMap((words) => {
      if (words.start + words.text.length <= start) return [words];
      if (words.start < start + removed) return [];

      return [{ ...words, start: words.start + added - removed }];
    });
  }

  function commitAtCurrentCaret() {
    if (!range || composing) return;

    if (hasPartial) {
      const { start, end } = range;
      committed.push({ start, text: seen.slice(start, end), replaced });
    }

    moveCommitted(editBetween(seen, input.value, caret().end));
    committedPrefix = lastTranscript;
    aimAtCaret();
  }

  function writeInsertion(targetRange, insertText) {
    const next = insertion(input.value, targetRange, insertText);
    const { start, end } = targetRange;
    moveCommitted({ start, removed: end - start, added: next.range.end - start });
    seen = next.text;
    writing = true;
    input.value = next.text;
    if (input.isConnected) input.setSelectionRange(next.range.end, next.range.end);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    writing = false;

    return next.range;
  }

  // Takes back the words written that are not final yet, and puts back what they replaced.
  function dropPartial() {
    if (range && hasPartial && range.end > range.start) writeInsertion(range, replaced);
  }

  // Takes back every word of the utterance that is still in the box as it was heard.
  function dropUtterance() {
    dropPartial();
    while (committed.length > 0) {
      const { start, text, replaced: before } = committed.pop();
      const end = start + text.length;
      if (input.value.slice(start, end) === text) writeInsertion({ start, end }, before);
    }
  }

  function applyTranscript(text, isFinal) {
    if (!input.isConnected) {
      cancel();

      return;
    }

    if (composing) {
      pendingEvent = { text, isFinal };

      return;
    }

    // Detect caret movement mid-drag or during key repeat before overwriting the old range.
    if (range && hasPartial && caretMoved()) commitAtCurrentCaret();

    const instead = isFinal ? finalInterceptor?.(text) : null;
    if (instead) {
      dropUtterance();
      forgetUtterance();
      instead();

      return;
    }

    lastTranscript = text;
    const delta = sliceDelta(text, committedPrefix);
    if (!range) aimAtCaret();

    // Do not erase a fresh user selection when an update only revises the committed prefix.
    const keepsSelection = !hasPartial && delta === "" && range.end > range.start;
    if (!keepsSelection) {
      range = writeInsertion(range, delta);
      hasPartial = delta.length > 0;
    }

    if (isFinal) forgetUtterance();
  }

  // The level is drawn once a frame at most.
  let levelRaf = null;
  let pendingLevel = 0;

  function drawLevel() {
    levelRaf = null;
    meter.style.setProperty("--level", String(pendingLevel));
  }

  function showLevel(level) {
    pendingLevel = Math.max(0, Math.min(1, Number(level) || 0));
    if (typeof requestAnimationFrame !== "function") drawLevel();
    else levelRaf ??= requestAnimationFrame(drawLevel);
  }

  function cleanup() {
    if (levelRaf !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(levelRaf);
      levelRaf = null;
    }

    for (const release of releases.splice(0)) release();
    if (composing && pendingEvent?.isFinal) {
      deferredFinal = { text: pendingEvent.text, onFinal: finalInterceptor };
    } else {
      forgetUtterance();
    }

    const wasActive = active === controller;
    if (wasActive) active = null;
    pendingEvent = null;
    finalInterceptor = null;
    setVisual("idle");
    if (wasActive && pendingStart && pendingStart.controller !== controller) {
      const next = pendingStart;
      pendingStart = null;
      next.controller.start(next.options);
    }
  }

  function fail(message) {
    pendingStart = null;
    if (message) onError(message);
    cleanup();
  }

  function handleEvent(event) {
    if (!input.isConnected) {
      cancel();

      return;
    }

    if (event.type === "transcript") applyTranscript(event.text ?? "", Boolean(event.isFinal));
    else if (event.type === "level") showLevel(event.level);
    else if (event.type === "error") fail(event.message);
    else if (event.type === "state") {
      if (event.state === "denied" || event.state === "restricted") fail(event.message);
      else if (event.state === "idle") cleanup();
      else setVisual(event.state);
    }
  }

  function start(options = {}) {
    const bridge = window.postil?.dictation;
    if (!bridge) {
      onError("Dictation is not available.");

      return;
    }

    if (active === controller) return;
    if (!input.isConnected) return;

    if (active) {
      // Hand off cleanly: wait for the active box to reach `idle` before starting this one.
      pendingStart = { controller, options };
      active.stop();

      return;
    }

    active = controller;
    input.focus();
    forgetUtterance();
    aimAtCaret();
    pendingEvent = null;
    deferredFinal = null;
    finalInterceptor = typeof options.onFinal === "function" ? options.onFinal : null;
    setVisual("starting");

    releases.push(bridge.subscribe(handleEvent));

    const dialog = input.closest("dialog");
    if (dialog) {
      const onClose = () => cancel();
      dialog.addEventListener("close", onClose, { once: true });
      releases.push(() => dialog.removeEventListener("close", onClose));
    }

    const observeRoot = dialog ?? input.closest(".composer")?.parentElement ?? document.body;
    if (typeof MutationObserver !== "undefined" && observeRoot) {
      const observer = new MutationObserver(() => {
        if (!input.isConnected) cancel();
      });
      observer.observe(observeRoot, { childList: true, subtree: true });
      releases.push(() => observer.disconnect());
    }

    const context = contextProvider();
    bridge.start(context.length > 0 ? { context } : undefined);
  }

  function stop() {
    if (active !== controller) return;
    if (state === "stopping") return;

    setVisual("stopping");
    window.postil?.dictation?.stop();
  }

  function cancel() {
    if (pendingStart?.controller === controller) pendingStart = null;
    if (active !== controller) return;

    // Drop any uncommitted partial when the box is removed or cancelled, even if detached,
    // so synced JS state (`composer.text`, question `values`) reverts too.
    dropPartial();
    pendingStart = null;
    cleanup();
    window.postil?.dictation?.cancel();
  }

  // Engineer types while a partial is shown: commit the partial where it is and continue from
  // the new caret.
  input.addEventListener("input", () => {
    if (writing || composing || active !== controller) return;
    commitAtCurrentCaret();
  });

  // Engineer moves the caret with keys or pointer while a partial is shown: commit where it is
  // and continue at the new caret.
  function checkCaretMoved() {
    if (writing || composing || active !== controller || !range) return;
    if (caretMoved()) commitAtCurrentCaret();
  }

  input.addEventListener("keyup", checkCaretMoved);
  input.addEventListener("mouseup", checkCaretMoved);
  input.addEventListener("select", checkCaretMoved);

  // Input method composition: wait for composition to finish before inserting transcript text.
  input.addEventListener("compositionstart", () => {
    composing = true;
  });
  input.addEventListener("compositionend", () => {
    composing = false;
    if (deferredFinal) {
      const { text, onFinal } = deferredFinal;
      deferredFinal = null;
      finalInterceptor = onFinal;
      commitAtCurrentCaret();
      applyTranscript(text, true);
      finalInterceptor = null;

      return;
    }
    if (pendingEvent && active === controller) {
      const next = pendingEvent;
      pendingEvent = null;
      commitAtCurrentCaret();
      applyTranscript(next.text, next.isFinal);
    }
  });

  button.addEventListener("click", () => {
    if (active === controller) stop();
    else start();
  });

  const controller = { button, start, stop, cancel };
  attached.set(input, controller);

  return controller;
}

function buildMicIcon() {
  if (typeof document.createElementNS !== "function") {
    return el("span", "dictation-icon", "Mic");
  }

  const svg = svgNode("svg", {
    class: "dictation-icon",
    viewBox: "0 0 16 16",
    width: "14",
    height: "14",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": "1.4",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "aria-hidden": "true",
  });
  svg.append(
    svgNode("rect", { x: "5.5", y: "2", width: "5", height: "7.5", rx: "2.5" }),
    svgNode("path", { d: "M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.2M5.75 14.2h4.5" }),
  );

  return svg;
}

function svgNode(tag, attributes) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);

  return node;
}
