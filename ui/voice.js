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

// What `raw` says after its first word or words, `prefix` (a pattern), as said: its case and
// punctuation are kept, but for what stands around `prefix` and the quotes around it all.
function saidAfter(raw, prefix) {
  const said = raw.trim();
  const lead = new RegExp(`^[.,!?;:"'()[\\]{}\\s]*${prefix}\\b[\\s,.:;!?-]*`, "i");
  const tail = said.replace(lead, "").trim();
  const quoted = /^["']/.test(said) && /["']$/.test(tail);

  return quoted ? tail.slice(0, -1).trim() : tail;
}

// The commands that go on with words of the engineer's own: how the normalized utterance
// starts, the command's type and label, the name its words go by, how they are read from the
// utterance as said and as normalized, the context's flag it needs, and what is said without it.
const OPEN_ENDED = [
  {
    starts: /^note /,
    type: "note",
    label: "Note",
    field: "text",
    words: (raw) => saidAfter(raw, "note"),
    needs: "hasTarget",
    reason: "Nothing selected for a note.",
  },
  {
    starts: /^ask /,
    type: "ask",
    label: "Ask",
    field: "text",
    words: (raw) => saidAfter(raw, "ask"),
    needs: "hasTarget",
    reason: "Nothing selected to ask about.",
  },
  {
    starts: /^open /,
    type: "open",
    label: "Open",
    field: "query",
    words: (_raw, norm) => norm.slice("open ".length),
    needs: "projectOpen",
    reason: "No project open.",
  },
  // The name as said, its case and inner punctuation kept, for the index.
  {
    starts: /^go ?to /,
    type: "goto",
    label: "Go to",
    field: "name",
    words: (raw) =>
      saidAfter(raw, "go\\s*to")
        .replace(/[.,!?;:"'()[\]{}]+$/, "")
        .trim(),
    needs: "projectOpen",
    reason: "No project open.",
  },
];

const noop = (reason) => ({ type: "noop", reason });

// The command `transcript` (`norm`, normalized) says, before the context is asked: `{ says,
// allowed, reason }`, what it is, whether the context has what it needs and what is said if not.
function spoken(transcript, norm, context) {
  const fixed = FIXED.get(norm);
  if (fixed) {
    const [type, label, needs, reason] = fixed;

    return { says: { type, label }, allowed: context[needs], reason };
  }

  if (norm === "send") {
    const confirm = Boolean(context.sendOpen);

    return {
      says: { type: "send", confirm, label: confirm ? "Send notes" : "Open send" },
      allowed: confirm || context.canSend,
      reason: "Nothing to send.",
    };
  }

  const open = OPEN_ENDED.find(({ starts }) => starts.test(norm));
  const words = open?.words(transcript, norm);
  if (!words) return null;

  const { type, label, field, needs, reason } = open;

  return { says: { type, [field]: words, label }, allowed: context[needs], reason };
}

// Matches a full utterance against the fixed voice command grammar and checks `context` so a
// command with nothing to act on returns `{ type: "noop", reason }` instead of failing silently.
// Returns `null` when the utterance does not match any command.
export function command(transcript, context = {}) {
  const norm = normalize(transcript);
  if (!norm) return null;

  // Resolve is the one command allowed while a modal dialog (specifically the note dialog) is open.
  if (norm === "resolve") {
    return context.noteDialogOpen
      ? { type: "resolve", label: "Resolve" }
      : noop("Nothing to resolve.");
  }

  const heard = spoken(transcript, norm, context);
  if (!heard) return null;
  if (context.dialogOpen) return noop("Close the dialog first.");

  return heard.allowed ? heard.says : noop(heard.reason);
}
