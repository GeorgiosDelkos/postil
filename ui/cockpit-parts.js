// The parts every view of the cockpit is made of: the icon button, the pill, the card that
// says the state first, and a run's steps as a row of beads.

import { diffView } from "./dialog-parts.js";
import { el, plainButton } from "./dom.js";
import { actOnSecondClick } from "./second-click.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { languageForPath, renderDiffText } from "./diff-parts.js";
import { partLines } from "./line-diff.js";
import { foldRun } from "./run-fold.js";
import { onFile, stepKey, toolRow } from "./run.js";
import { isStep } from "./status.js";

// A round button of one icon. `label` is its name and its hover text, `kind` as `uiIcon` takes it.
export function iconButton(icon, label, run, { key = null, disabled = false, pressed, kind } = {}) {
  const button = plainButton("icon-button");
  button.title = label;
  button.setAttribute("aria-label", label);
  button.disabled = disabled;
  // WebKit's Tab skips a button that does not say so.
  button.tabIndex = 0;
  if (key) button.dataset.focusKey = key;
  if (pressed !== undefined) button.setAttribute("aria-pressed", String(pressed));
  const mark = uiIcon(icon, "", kind);
  if (mark.dataset.kind) button.dataset.kind = mark.dataset.kind;
  button.append(mark);
  if (run) button.addEventListener("click", run);

  return button;
}

// An icon button for what cannot be taken back: held down, or clicked twice, it runs `act`.
// `armKey`, which names what it acts on, keeps it armed when the view is drawn again, and
// `confirmAfter` lets no second click act sooner than that after the first, so a double click
// does not (second-click.js, `actOnSecondClick`).
export function holdButton(
  icon,
  label,
  act,
  { key = null, disabled = false, armKey = null, confirmAfter = 0 } = {},
) {
  const button = iconButton(icon, `${label} (hold, or click twice)`, null, { key, disabled });
  button.setAttribute("aria-label", label);

  return askFirst(button, act, { armKey, confirmAfter }, (armed) =>
    button.setAttribute("aria-label", armed ? `Confirm ${label}` : label),
  );
}

// Has `button` ask once more before it runs `act`, with `say(armed)` putting in its words
// whether the next click acts. `options` are what `actOnSecondClick` takes besides.
function askFirst(button, act, options, say) {
  const show = (armed) => {
    button.classList.toggle("is-armed", armed);
    say(armed);
  };
  actOnSecondClick(button, {
    ...options,
    arm: () => show(true),
    disarm: () => show(false),
    act,
  });

  return button;
}

// A button of words, `main` for the one thing to do next.
export function pill(
  label,
  run,
  { main = false, tone = null, key = null, disabled = false, icon = null } = {},
) {
  const button = plainButton(`pill${main ? " is-main" : ""}${tone ? ` tone-${tone}` : ""}`);
  button.disabled = disabled;
  if (key) button.dataset.focusKey = key;
  if (icon) button.append(uiIcon(icon));
  button.append(el("span", "", label));
  if (run) button.addEventListener("click", run);

  return button;
}

// The dock's main action, at its right end.
export function mainPill(label, icon, run, tone = null) {
  const button = pill(label, run, { main: true, tone, icon, key: "dock-main" });
  button.classList.add("dock-main");
  return button;
}

// The classes a main pill wears for what it makes or answers (ui/styles/cockpit.css).
const MAIN_TONES = [
  "tone-run",
  "tone-issue",
  "tone-code",
  "tone-review",
  "tone-plan",
  "tone-map",
  "tone-note",
  "tone-memory",
  "tone-auto",
  "tone-change",
  "tone-done",
  "tone-you",
];

// Makes `button` no longer the one thing to do next: it keeps its place and loses the main
// pill's ring, and with it the ink of what it makes.
export function demote(button) {
  button.classList.remove("is-main", "dock-main", ...MAIN_TONES);
}

// A pill that asks once more before it acts: its second click, or a hold, runs `act`.
// `options` are `pill`'s, and `armKey`, as `holdButton` takes it, and `confirmAfter`, how long
// a second click does not yet confirm (second-click.js, `actOnSecondClick`). `ask()` is what it
// asks as it is armed, null for "Confirm" and its label.
export function confirmPill(
  label,
  act,
  { armKey = null, confirmAfter = 0, ask = () => null, ...options } = {},
) {
  const button = pill(label, null, options);
  const text = button.lastChild;
  button.title = `${label} (hold, or click twice)`;

  return askFirst(button, act, { armKey, confirmAfter, asks: ask }, (armed) => {
    text.textContent = armed ? (ask() ?? `Confirm ${label.toLowerCase()}`) : label;
  });
}

const TONE = {
  busy: "work",
  live: "work",
  accent: "work",
  attention: "you",
  done: "done",
  failed: "fail",
};

// The tone class's name (`tone-<it>`) for a status's tone in status.js's words.
export function toneOf(tone) {
  return TONE[tone] ?? "rest";
}

// The card that leads a view: a light in the state's colour with who or what it is about, the
// state in a few words, and one quiet line. `agent` shows its logo in the light in place of
// `icon`; `busy` lets the light go round. `sub` and `end` are text or nodes. `kind` is what the
// icon stands for, when its name does not say (`uiIcon`): a bolt here is always an agent's work.
export function hero({
  tone,
  icon,
  kind = icon === "bolt" ? "run" : undefined,
  agent = null,
  title,
  sub = [],
  end = [],
  busy = false,
}) {
  const card = el("div", `hero tone-${tone}`);
  const orb = el("span", `orb${busy ? " is-busy" : ""}`);
  orb.append((agent && agentLogoIcon(agent)) || uiIcon(icon, "", kind));
  const text = el("div", "hero-text");
  const heading = el("strong", "hub-pane-title", title);
  heading.title = title;
  text.append(heading);
  const said = [sub].flat().filter(Boolean);
  if (said.length) {
    const line = el("span", "hero-sub");
    // Each part with the dot before it, so no line ends in one; the first of a line has its
    // dot cut off (cockpit.css).
    for (const part of said) {
      const each = el("span", "hero-part");
      each.append(el("span", "hero-dot", "·"), part);
      line.append(each);
    }
    text.append(line);
  }

  const right = el("div", "hero-end");
  right.append(...[end].flat().filter(Boolean));
  card.append(orb, text, right);

  return card;
}

// Lights in a row, one per thing that must be right: `{ icon, label, value, tone, title }` each,
// the state in its light and one word under it, the rest in its hover text.
export function lamps(items) {
  const card = el("div", "row-card lamps");
  for (const { icon, label, value, tone, title = value } of items) {
    const lamp = el("div", `lamp tone-${toneOf(tone)}`);
    lamp.title = `${label}: ${title}`;
    const orb = el("span", "orb");
    orb.append(uiIcon(icon));
    lamp.append(orb, el("span", "lamp-label", label), el("span", "lamp-value", value));
    card.append(lamp);
  }
  return card;
}

// Icons for what waits behind them, and under them the one that is open. `peeks` are
// `{ key, icon, kind, label, draw, count, bare }`: `kind` is as `uiIcon` takes it, `count` stands
// beside the icon, and a `bare` one is drawn without a card around it. `open` is the open one's
// key or null, and `choose(key)` is called with the key picked, null to close it.
export function peekRow(peeks, open, choose) {
  const row = el("div", "peeks");
  for (const { key, icon, kind, label, count = 0 } of peeks) {
    const button = iconButton(icon, label, () => choose(open === key ? null : key), {
      key: `peek:${key}`,
      kind,
    });
    button.setAttribute("aria-expanded", String(open === key));
    if (count > 0) {
      button.append(el("span", "num", String(count)));
      button.setAttribute("aria-label", `${label}, ${count}`);
    }

    row.append(button);
  }

  const shown = peeks.find(({ key }) => key === open);
  if (!shown) return [row];
  if (shown.bare) return [row, shown.draw()];

  const card = el("div", "work-prose-card peek");
  card.append(el("div", "hub-subhead", shown.label), shown.draw());

  return [row, card];
}

const STEP_ICON = {
  read: "plan",
  edit: "note",
  delete: "trash",
  move: "arrowRight",
  search: "search",
  execute: "terminal",
  think: "sparkles",
  fetch: "cloud",
};

// How many beads fit the card: a longer run shows its last ones.
const BEADS = 18;
const DIFF_LINES = 32;

// The changed lines of a diff with `around` lines on each side, and how many were left out.
// Pure, for `node --test`.
export function nearChanges(lines, around = 3, most = DIFF_LINES) {
  const keep = new Set();
  lines.forEach((line, index) => {
    if (line.kind === "same") return;
    for (let at = index - around; at <= index + around; at += 1) keep.add(at);
  });
  const shown = [];
  let last = -1;
  for (let index = 0; index < lines.length; index += 1) {
    if (!keep.has(index)) continue;
    if (shown.length >= most) break;

    shown.push({ ...lines[index], gap: last >= 0 && index > last + 1 });
    last = index;
  }

  return shown;
}

function stepBody(item) {
  const diff = (item.output ?? []).find((part) => part.type === "diff");
  if (!diff) return null;

  const path = diff.path ?? item.places?.[0]?.path ?? "";
  const lines = nearChanges(partLines(diff));
  if (lines.length === 0) return diffView(diff);

  const body = el("div", "step-diff");
  const lang = languageForPath(path);
  for (const line of lines) {
    const row = el("div", `step-line is-${line.kind}${line.gap ? " has-gap" : ""}`);
    const mark = { add: "+", del: "−", same: "" }[line.kind];
    row.append(el("span", "step-mark", mark), renderDiffText(line.text, null, lang));
    body.append(row);
  }

  return body;
}

// The steps of run `view`, one bead each, and the one picked under them: what it did, to what,
// and the lines it changed. `picked` is a step's key, or null to follow the latest; `pick(key)`
// chooses one and `open(key)` shows all of it. Null for a run with no step yet.
export function stepsCard({ view, live, picked, pick, open }) {
  const steps = foldRun(view.entries).items.filter(isStep);
  if (steps.length === 0) return null;

  const found = steps.findIndex((item) => stepKey(item) === picked);
  const at = found >= 0 ? found : steps.length - 1;
  const item = steps[at];
  const row = toolRow(item, live);

  const card = el("section", "steps-card");
  const head = el("div", "steps-head");
  const what = plainButton("steps-what");
  what.title = `Show all of this step: ${item.title}`;
  what.dataset.focusKey = `step-open:${view.id}`;
  what.append(
    el("span", "steps-verb", onFile(item) ? row.verb : ""),
    el("span", "steps-target", row.target),
  );
  what.addEventListener("click", () => open(stepKey(item)));
  const failed = row.state === "failed";
  head.append(
    uiIcon(STEP_ICON[item.tool] ?? "bolt", "steps-icon"),
    what,
    el(
      "span",
      `steps-state num${failed ? " tone-fail" : ""}`,
      row.state === "done" ? "" : row.state,
    ),
    el("span", "num", `${at + 1} / ${steps.length}`),
  );

  const from = Math.max(0, Math.min(at - BEADS + 4, steps.length - BEADS));
  const beads = el("div", "beads");
  beads.setAttribute("role", "group");
  beads.setAttribute("aria-label", "Steps");
  steps.slice(from, from + BEADS).forEach((step, offset) => {
    const index = from + offset;
    const each = toolRow(step, live);
    const state = each.state === "failed" ? " tone-fail" : each.running ? " is-running" : "";
    const bead = plainButton(`bead${state}`);
    bead.title = `${each.verb} ${each.target}`;
    bead.setAttribute("aria-label", `Step ${index + 1}: ${each.verb} ${each.target}`);
    bead.setAttribute("aria-pressed", String(index === at));
    bead.dataset.focusKey = `bead:${view.id}:${index}`;
    bead.append(uiIcon(STEP_ICON[step.tool] ?? "bolt"));
    // The last one again follows the run as it goes on.
    bead.addEventListener("click", () => pick(index === steps.length - 1 ? null : stepKey(step)));
    beads.append(bead);
  });
  beads.addEventListener("keydown", (event) => {
    const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    const next = by && steps[at + by];
    if (!next) return;

    event.preventDefault();
    pick(at + by === steps.length - 1 ? null : stepKey(next), `bead:${view.id}:${at + by}`);
  });

  card.append(head, beads);
  const body = stepBody(item);
  if (body) card.append(body);

  return card;
}
