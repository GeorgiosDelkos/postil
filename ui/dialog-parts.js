// Parts that dialogs and views share: a diff, a Review section, the review button with its
// picker of reviewers, the summary a run leads with, the tabs below it, the warning an ask
// shows, a list's filter pill and search box, and a permission request's card.

import { closeButton, countText, el, plainButton, seenCode } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { partLines } from "./line-diff.js";
import { keyFor, permissionKeys } from "./run.js";
import { pickedReviewers, reviewCandidates } from "./settings.js";

// A dialog's header: `lead` (an icon) before the title `title`, whose id `titleId` labels the
// dialog and whose `titleClass` adds to its own, then `where` in muted text, and at the right
// end `actions` before the close button, which runs `onClose`.
export function dialogHeader({
  title,
  titleId,
  titleClass = "",
  where,
  lead = [],
  actions = [],
  onClose,
}) {
  const head = el("header", "note-dialog-header");
  const heading = el("h2", `note-dialog-title ${titleClass}`.trim(), title);
  heading.id = titleId;
  const right = el("span", "note-dialog-actions");
  right.append(...actions, closeButton(onClose));
  head.append(...lead, heading, el("span", "note-dialog-where", where), right);

  return head;
}

// A dialog's section: its label `label` above `content`.
export function dialogSection(label, ...content) {
  const part = el("section", "note-dialog-section");
  const heading = el("div", "note-dialog-label");
  heading.append(el("span", "", label));
  part.append(heading, ...content);

  return part;
}

// Run `run`'s permission request `request` as a card, under `label`, with a button per option:
// `answer(runId, request, optionId)` sends the one chosen. With `focusPrefix`, each button has a
// focus key, for a view that draws the card again (dom.js, `keepFocus`). The Run tab's, and
// the Runs view's.
export function permissionCard(run, request, answer, label, focusPrefix = null) {
  const card = el("div", "permission open");
  card.append(el("div", "permission-label", label), el("div", "permission-title", request.title));
  const keys = permissionKeys(request.options);
  const buttons = el("div", "permission-actions");
  for (const option of request.options) {
    const primary = option.kind === "allow_once";
    const button = plainButton(primary ? "button primary tone-you" : "button");
    if (focusPrefix) button.dataset.focusKey = `${focusPrefix}:${option.id}`;
    button.append(option.name);
    const key = keyFor(keys, option.id);
    if (key) button.append(el("kbd", "", key));
    button.addEventListener("click", () => void answer(run.id, request.request, option.id));
    buttons.append(button);
  }

  card.append(buttons);

  return card;
}

// A diff as lines marked removed, added or unchanged (line-diff.js, `partLines`).
export function diffView(diff) {
  const view = el("pre", "tool-diff");
  const marks = { same: "  ", del: "- ", add: "+ " };
  for (const line of partLines(diff)) {
    view.append(seenCode("span", line.kind, `${marks[line.kind]}${line.text}\n`));
  }

  return view;
}

// A Review section, its label `title` and the button that starts the settings' reviewers,
// `names` in order, with `start()`. The button says "Review again" once the run has a review
// (`reviewed`), and is off while `busy` (a run is under way) or with no reviewers set. Below
// the label, before any review, a line says who would review.
export function reviewSection(title, { reviewed, names, busy, start, hintClass }) {
  const part = el("section", "note-dialog-section");
  const label = el("div", "note-dialog-label");
  label.append(el("span", "", title));
  const button = plainButton("button", reviewed ? "Review again" : "Review");
  button.disabled = busy || names.length === 0;
  button.title = names.length
    ? `Reviewers in order: ${names.join(", ")}`
    : "Add reviewers in Settings first";
  button.addEventListener("click", () => {
    // Once: a second click would only be refused, as a run is then under way.
    button.disabled = true;
    Promise.resolve(start()).finally(() => {
      if (button.isConnected) button.disabled = false;
    });
  });
  label.append(button);
  part.append(label);
  if (!reviewed) {
    const hint = names.length
      ? `Not reviewed yet. Reviewers: ${names.join(", ")}.`
      : "Not reviewed yet. Add reviewers in Settings.";
    part.append(el("div", hintClass, hint));
  }

  return part;
}

// The Review button of a run's action bar, split: the button reviews with the reviewers ticked
// in `pick` (the settings' own until the engineer changes it), and ▾ shows the picker
// (`reviewPicker`) to tick others. `candidates` are settings.js's `reviewCandidates`; `pick` is
// `{ open, picked }`, `picked` a Set of keys, kept by the dialog across redraws; `start(slots)`
// starts the review, and `redraw()` draws the dialog again once `pick` changed.
function reviewButton({ reviewed, candidates, pick, busy, start, redraw }) {
  const chosen = pickedReviewers(candidates, pick.picked);
  const starting = Boolean(pick.starting && pick.startingRoot === pick.root);
  const group = el("span", "split-button");
  const word = reviewed ? "Review again" : "Review";
  const button = plainButton("button", chosen.length > 1 ? `${word} · ${chosen.length}` : word);
  button.disabled = busy || starting || chosen.length === 0;
  button.title = chosen.length
    ? `Reviewers in order: ${chosen.map((each) => `${each.label} (${each.role})`).join(", ")}`
    : "Pick at least one reviewer";
  button.addEventListener("click", () => {
    if (pick.starting && pick.startingRoot === pick.root) return;

    // Once: a second click would only be refused, as a run is then under way.
    const rootAtClick = pick.root;
    pick.starting = true;
    pick.startingRoot = rootAtClick;
    button.disabled = true;
    const wasOpen = pick.open;
    pick.open = false;
    if (wasOpen) redraw?.();
    Promise.resolve(start(chosen.map((each) => each.slot))).finally(() => {
      if (pick.startingRoot === rootAtClick) pick.starting = false;
      if (button.isConnected) button.disabled = false;
      redraw?.();
    });
  });
  const more = plainButton("button split-button-more", "▾");
  more.title = "Pick the reviewers";
  more.setAttribute("aria-label", "Pick the reviewers");
  more.setAttribute("aria-expanded", String(pick.open));
  more.disabled = candidates.length === 0;
  more.addEventListener("click", () => {
    pick.open = !pick.open;
    redraw();
  });
  group.append(button, more);

  return group;
}

// Keeps `pick` (`reviewButton`) to thread `root` and the settings it was made from: another
// thread, or reviewers changed in Settings (`choices`), start again from the settings' own
// ticks; a tick on a reviewer no longer offered is dropped.
function keepPick(pick, root, candidates, choices) {
  const made = JSON.stringify(choices);
  if (pick.root !== root || pick.made !== made) {
    pick.root = root;
    pick.made = made;
    pick.open = false;
    pick.picked = new Set(candidates.filter((each) => each.picked).map((each) => each.key));

    return;
  }

  const offered = new Set(candidates.map((each) => each.key));
  pick.picked = new Set([...pick.picked].filter((key) => offered.has(key)));
}

// The picker the ▾ of `reviewButton` shows, under the action bar: a row per candidate with a
// box to tick it and its part in the review, in the order they review.
function reviewPicker({ candidates, pick, redraw }) {
  const part = el("section", "review-picker");
  const head = el("div", "review-picker-head");
  head.append(
    el("span", "review-picker-title", "Reviewers for this review"),
    el("span", "muted", "In order: the last one judges the findings and makes the changes."),
  );
  const roles = new Map(pickedReviewers(candidates, pick.picked).map((each) => [each.key, each]));
  const rows = el("div", "review-picker-rows");
  for (const candidate of candidates) {
    const row = el("label", "review-picker-row");
    const box = el("input");
    box.type = "checkbox";
    box.checked = pick.picked.has(candidate.key);
    box.addEventListener("change", () => {
      if (box.checked) pick.picked.add(candidate.key);
      else pick.picked.delete(candidate.key);
      redraw();
    });
    const role = roles.get(candidate.key)?.role ?? "";
    row.append(box, el("span", "review-picker-name", candidate.label));
    row.append(el("span", "review-picker-role muted", role));
    rows.append(row);
  }

  part.append(head, rows);
  if (roles.size === 0) part.append(el("div", "note-dialog-why failed", "Pick one."));

  return part;
}

// Keeps `pick` on thread `root`, and gives what `reviewControls` takes of it: `choices` are the
// settings' reviewers and the agents enabled, `{ reviewers, enabled }`.
export function pickOptions(pick, root, choices, redraw) {
  const candidates = reviewCandidates(choices.reviewers, choices.enabled);
  keepPick(pick, root, candidates, choices);

  return { candidates, pick, redraw };
}

// The review button for `options` (`pickOptions`), and in `picker` what it has open, if anything.
export function reviewControls(options, { reviewed, busy, start }) {
  return {
    button: reviewButton({ ...options, reviewed, busy, start }),
    picker: options.pick.open ? [reviewPicker(options)] : [],
  };
}

// What of `pick` is drawn for thread `root`, for the digest of a view.
export function pickKey(pick, root) {
  if (pick.root !== root) return null;

  return [pick.open, Boolean(pick.starting && pick.startingRoot === root), [...pick.picked]];
}

const TAB_ICON = {
  conversation: "ask",
  steps: "terminal",
  checks: "shieldCheck",
  context: "layers",
};

// Tabs over a dialog's detail, as a pull request's page has Conversation, Commits and Checks:
// `tabs` each `{ key, label, count }`, `current` the key shown, `choose(key)` shows another.
// The arrow keys move between them, as tabs do.
export function tabBar(tabs, current, choose) {
  const bar = el("div", "detail-tabs");
  bar.setAttribute("role", "tablist");
  const buttons = tabs.map((tab) => {
    const button = plainButton("detail-tab");
    button.setAttribute("role", "tab");
    button.dataset.tab = tab.key;
    button.dataset.focusKey = `detail-tab:${tab.key}`;
    const selected = tab.key === current;
    button.setAttribute("aria-selected", String(selected));
    button.tabIndex = selected ? 0 : -1;
    if (TAB_ICON[tab.key]) {
      button.title = tab.label;
      const mark = uiIcon(TAB_ICON[tab.key]);
      if (mark.dataset.kind) button.dataset.kind = mark.dataset.kind;
      button.append(mark, el("span", "visually-hidden", tab.label));
    } else {
      button.append(el("span", "", tab.label));
    }

    if (tab.count) button.append(el("span", "detail-tab-count", String(tab.count)));
    button.addEventListener("click", () => choose(tab.key));

    return button;
  });
  bar.addEventListener("keydown", (event) => {
    const by = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!by) return;

    event.preventDefault();
    const at = tabs.findIndex((tab) => tab.key === current);
    const next = tabs[(at + by + tabs.length) % tabs.length];

    // Choosing draws the detail again, this bar too: the new tab is found where it was drawn.
    const scope = bar.closest("dialog") ?? bar.parentElement;
    choose(next.key);
    const drawn = [...scope.querySelectorAll(`.detail-tab[data-tab="${next.key}"]`)];
    drawn.find((tab) => tab.offsetParent !== null)?.focus();
  });
  bar.append(...buttons);

  return bar;
}

// The box a run's dialog leads with, as a pull request's page on GitHub leads with its checks:
// `summary` from status.js (`runSummary`), drawn as its status in words, a bar, and its facts as
// chips. The bar fills to `progress`, or runs on while that is null. `meta`, when given, is a node
// beside the status (the time it took, say).
export function summaryBox({ tone, text, progress, facts }, meta = null) {
  const box = el("section", `run-summary summary-${tone}`);
  const head = el("div", "run-summary-head");
  head.append(el("span", "run-summary-text", text));
  if (meta) head.append(meta);
  const bar = el("div", "run-progress");
  bar.setAttribute("role", "progressbar");
  bar.setAttribute("aria-label", text);
  bar.setAttribute("aria-valuemin", "0");
  bar.setAttribute("aria-valuemax", "100");
  const fill = el("span", "run-progress-fill");
  bar.append(fill);
  if (progress === null) {
    bar.classList.add("indeterminate");
  } else {
    const percent = Math.round(progress * 100);
    fill.style.width = `${percent}%`;
    bar.setAttribute("aria-valuenow", String(percent));
  }

  box.append(head, bar);
  if (facts.length) {
    const chips = el("div", "run-summary-facts");
    for (const fact of facts)
      chips.append(el("span", `run-summary-fact tone-${fact.tone}`, fact.label));
    box.append(chips);
  }

  return box;
}

// What an ask says when the working tree has changes since the last commit, from
// `GET api/run/uncommitted` (src/site.rs, `UncommittedView`): the agent reads the last
// commit, and when the asked file is among the changes, its lines there may differ
// (docs/review-assist.md, "Where read-only agents run"). Null when clean.
export function askWarning(reply) {
  if (reply.uncommitted === 0) return null;

  const warning = el("div", "send-warning");
  if (reply.uncommitted === null) {
    const unknown = `Could not check your working tree for uncommitted changes (${reply.uncommittedError}). The agent reads the last commit.`;
    warning.append(el("div", "", unknown));

    return warning;
  }

  const changes = countText(reply.uncommitted, "change");
  warning.append(
    el(
      "div",
      "",
      `Your working tree has ${changes} since the last commit. The agent reads that commit and does not see them.`,
    ),
  );
  if (reply.uncommittedNoted.length) {
    warning.append(
      el("div", "", `${reply.uncommittedNoted[0]} is among them: its lines may differ there.`),
    );
  }

  return warning;
}
