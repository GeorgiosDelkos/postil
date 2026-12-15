// Voice command grammar (docs/review-assist.md, "Voice commands").
//
// `command(transcript, context) -> Command | null` is pure so `ui/voice.test.js` tests every
// command, normalization rule, rejected utterance, and empty-context guard without a browser.
//
// Destructive actions (Apply, Discard, deleting a note, saving a memory, opening a pull
// request) intentionally have no voice command.

const NUMBER_WORDS = new Map([
  ["zero", "0"],
  ["one", "1"],
  ["two", "2"],
  ["three", "3"],
  ["four", "4"],
  ["five", "5"],
  ["six", "6"],
  ["seven", "7"],
  ["eight", "8"],
  ["nine", "9"],
  ["ten", "10"],
  ["eleven", "11"],
  ["twelve", "12"],
  ["thirteen", "13"],
  ["fourteen", "14"],
  ["fifteen", "15"],
  ["sixteen", "16"],
  ["seventeen", "17"],
  ["eighteen", "18"],
  ["nineteen", "19"],
  ["twenty", "20"],
]);

// The commands that are one fixed utterance and need one thing of the context: the command's
// type and label, the context's flag it needs, and what is said without it.
const FIXED = new Map([
  ["next", ["next", "Next", "changesOpen", "Nothing to step through."]],
  ["previous", ["previous", "Previous", "changesOpen", "Nothing to step through."]],
  ["prev", ["previous", "Previous", "changesOpen", "Nothing to step through."]],
  ["save", ["save", "Save", "composerOpen", "Nothing to save."]],
  ["show map", ["show-map", "Show map", "projectOpen", "No project open."]],
  ["show code", ["show-code", "Show code", "projectOpen", "No project open."]],
  ["show changes", ["show-changes", "Show changes", "hasChanges", "No changes to show."]],
  ["stop", ["stop", "Stop run", "liveRun", "No run to stop."]],
]);

const TRAILING_PUNCT = /[.,!?;:"'()[\]{}]+$/;

// Normalizes an utterance for command matching: lowercases, turns punctuation anywhere into a
// space, converts standalone number words to digits, and collapses whitespace. "open app.js"
// reads "open app js", which still finds app.js: the file search ignores spaces (ui/fuzzy.js).
export function normalize(transcript) {
  if (typeof transcript !== "string") return "";
  const cleaned = transcript
    .trim()
    .replace(/[.,!?;:"'()[\]{}]+/g, " ")
    .toLowerCase();
  if (!cleaned) return "";
  return cleaned
    .split(/\s+/)
    .filter(Boolean)
    .map((word) => NUMBER_WORDS.get(word) ?? word)
    .join(" ");
}

// Strips a matched command prefix from `raw` while preserving original casing and punctuation
// in the remaining tail (handling leading quotes/punctuation and punctuation attached to keyword).
function extractAfterPrefix(raw, prefixRe) {
  let tail = raw.trim().replace(prefixRe, "").trim();
  if (/^["']/.test(raw.trim()) && /["']$/.test(tail)) {
    tail = tail.slice(0, -1).trim();
  }
  return tail;
}

// Matches a full utterance against the fixed voice command grammar and checks `context` so a
// command with nothing to act on returns `{ type: "noop", reason }` instead of failing silently.
// Returns `null` when the utterance does not match any command.
export function command(transcript, context = {}) {
  const norm = normalize(transcript);
  if (!norm) return null;

  // Resolve is the one command allowed while a modal dialog (specifically the note dialog) is open.
  if (norm === "resolve") {
    if (!context.noteDialogOpen) return { type: "noop", reason: "Nothing to resolve." };
    return { type: "resolve", label: "Resolve" };
  }

  const blockedByDialog = () =>
    context.dialogOpen ? { type: "noop", reason: "Close the dialog first." } : null;

  const fixed = FIXED.get(norm);
  if (fixed) {
    const [type, label, needs, reason] = fixed;
    return blockedByDialog() ?? (context[needs] ? { type, label } : { type: "noop", reason });
  }

  if (norm === "send") {
    const blocked = blockedByDialog();
    if (blocked) return blocked;
    if (!context.sendOpen && !context.canSend) {
      return { type: "noop", reason: "Nothing to send." };
    }
    return {
      type: "send",
      confirm: Boolean(context.sendOpen),
      label: context.sendOpen ? "Send notes" : "Open send",
    };
  }

  if (norm.startsWith("note ")) {
    const text = extractAfterPrefix(
      transcript,
      /^[.,!?;:"'()[\]{}\s]*note\b[\s.,!?;:"'()[\]{}-]*/i,
    );
    if (!text) return null;
    return (
      blockedByDialog() ??
      (context.hasTarget
        ? { type: "note", text, label: "Note" }
        : { type: "noop", reason: "Nothing selected for a note." })
    );
  }

  if (norm.startsWith("ask ")) {
    const text = extractAfterPrefix(transcript, /^[.,!?;:"'()[\]{}\s]*ask\b[\s.,!?;:"'()[\]{}-]*/i);
    if (!text) return null;
    return (
      blockedByDialog() ??
      (context.hasTarget
        ? { type: "ask", text, label: "Ask" }
        : { type: "noop", reason: "Nothing selected to ask about." })
    );
  }

  if (norm.startsWith("open ")) {
    const query = norm.slice("open ".length).trim();
    if (!query) return null;
    return (
      blockedByDialog() ??
      (context.projectOpen
        ? { type: "open", query, label: "Open" }
        : { type: "noop", reason: "No project open." })
    );
  }

  // "Go to" or "goto": the name as said, its case and inner punctuation kept, for the index.
  if (norm.startsWith("go to ") || norm.startsWith("goto ")) {
    const name = extractAfterPrefix(
      transcript,
      /^[.,!?;:"'()[\]{}\s]*go\s*to\b[\s.,!?;:"'()[\]{}-]*/i,
    )
      .replace(TRAILING_PUNCT, "")
      .trim();
    if (!name) return null;
    return (
      blockedByDialog() ??
      (context.projectOpen
        ? { type: "goto", name, label: "Go to" }
        : { type: "noop", reason: "No project open." })
    );
  }

  return null;
}
