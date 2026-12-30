// Shared controls for the Settings dialog and the Startup Wizard: the segmented control, font
// stepper, switch, agent tiles, custom agent form, and reviewer list. Both views use the same
// markup and rules (settings.js) so settings look and behave identically in both places.

import { contextMenu } from "./context-menu.js";
import { el, isComposing, plainButton, radioArrowKeys } from "./dom.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { effortOptions, effortView } from "./effort.js";
import { adapterLines, agentState } from "./settings.js";

export const THEMES = [
  ["system", "System", "monitor"],
  ["light", "Light", "sun"],
  ["dark", "Dark", "moon"],
];

export function controlButton(text, key, onClick, className = "button") {
  const node = plainButton(className, text);
  // Its key is its focus key too: a view drawn again gives a focused control's focus back to
  // the one drawn in its place (`keepFocus`).
  node.dataset.key = key;
  node.dataset.focusKey = key;
  // WebKit's Tab skips a button that does not say so.
  node.tabIndex = 0;
  node.addEventListener("click", onClick);

  return node;
}

// A `controlButton` of one icon, whose name and hover text are `label`.
export function iconControl(icon, label, key, onClick, { disabled = false, className = "" } = {}) {
  const node = controlButton("", key, onClick, `icon-button ${className}`.trim());
  node.append(uiIcon(icon));
  node.title = label;
  node.setAttribute("aria-label", label);
  node.disabled = disabled;

  return node;
}

// Settings that belong together, in one card; `title` heads it where a page has more than one.
export function settingSection(title, ...children) {
  const node = el("section", "settings-section");
  if (title) node.append(el("h3", "settings-heading", title));
  node.append(...children);

  return node;
}

// Rows in one card, with a hairline between them.
export function rowCard(...rows) {
  const node = el("div", "row-card");
  node.append(...rows.filter(Boolean));
  return node;
}

// One setting: an icon, its name, and its control at the end. What it does is the row's hover
// text, and is read out with the control's name.
export function settingRow(label, hint, control, { icon = null } = {}) {
  const node = el("div", "settings-row");
  if (icon) node.append(uiIcon(icon));
  node.append(el("span", "settings-label", label), control);
  if (hint) {
    node.title = hint;
    const target = control.matches("button, input, select, [role]") ? control : null;
    target?.setAttribute("aria-description", hint);
  }

  return node;
}

// A setting that is on or off: its row, whose switch has the same name. `key` is the switch's.
export function switchRow(label, hint, icon, key, on, flip, { disabled = false } = {}) {
  return settingRow(label, hint, toggleSwitch(key, on, flip, { label, disabled }), { icon });
}

// A group of mutually exclusive buttons `radios`, each `{ button, on, disabled }`, with the class
// `className` and the name `label`.
function radioGroup(className, label, radios) {
  const node = el("div", className);
  node.setAttribute("role", "radiogroup");
  if (label) node.setAttribute("aria-label", label);
  for (const { button, on, disabled } of radios) {
    button.setAttribute("role", "radio");
    button.setAttribute("aria-checked", String(on));
    button.disabled = disabled;
    node.append(button);
  }

  radioArrowKeys(radios.map(({ button }) => button));

  return node;
}

// Choices as tiles, one of them lit: `options` are `[value, label, icon]` each.
export function tileChoice(key, options, current, choose, { disabled = false, label } = {}) {
  const radios = options.map(([value, text, icon]) => {
    const button = controlButton("", `${key}-${value}`, () => choose(value), "tile");
    button.append(uiIcon(icon), el("span", "tile-name", text));

    return { button, on: value === current, disabled };
  });

  return radioGroup("tiles", label, radios);
}

// A row of mutually exclusive choices, as macOS draws a segmented control. `options` are
// `[value, label]` each, or `[value, label, true]` for one that is off; `label` names the row.
export function segmented(key, options, current, choose, { disabled = false, label } = {}) {
  const radios = options.map(([value, text, off = false]) => ({
    button: controlButton(text, `${key}-${value}`, () => choose(value), "segment"),
    on: value === current,
    disabled: disabled || off,
  }));

  return radioGroup("segmented", label, radios);
}

export function fontStepper(size, [smallest, largest], onStep, { disabled = false } = {}) {
  const stepper = el("div", "stepper");
  const smaller = iconControl("minus", "Smaller", "font-smaller", () => onStep(-1), {
    disabled: disabled || size <= smallest,
  });
  const larger = iconControl("plus", "Larger", "font-larger", () => onStep(1), {
    disabled: disabled || size >= largest,
  });
  stepper.append(smaller, el("span", "stepper-value", String(size)), larger);

  return stepper;
}

export function toggleSwitch(key, on, flip, { label, disabled = false } = {}) {
  const node = controlButton("", key, flip, "switch");
  node.setAttribute("role", "switch");
  node.setAttribute("aria-checked", String(on));
  if (label) node.setAttribute("aria-label", label);
  node.disabled = disabled;

  return node;
}

export function selectBox(key, label, options, value, choose, { disabled = false } = {}) {
  const node = el("select", "select");
  node.dataset.key = key;
  node.dataset.focusKey = key;
  node.setAttribute("aria-label", label);
  for (const [optionValue, text] of options) {
    const option = el("option", "", text);
    option.value = optionValue;
    option.selected = optionValue === value;
    node.append(option);
  }

  node.disabled = disabled;
  node.addEventListener("change", () => choose(node.value));

  return node;
}

// The mark before an agent's name in the list, one glyph per `agentState` kind; its shape and
// colour are CSS (`.agent-mark.<kind>`). Not installed is a hollow circle, with no glyph.
const AGENT_MARKS = { installed: "✓", missing: "!", unchecked: "–", absent: "" };

// The mark for `state`, `{ kind, label }` as `agentState` or `memoryState` gives it; the label
// is what a screen reader says.
export function stateMark(state) {
  const mark = el("span", `agent-mark ${state.kind}`, AGENT_MARKS[state.kind]);
  mark.setAttribute("role", "img");
  mark.setAttribute("aria-label", state.label);

  return mark;
}

// The agents as tiles, each a switch that lights up while the agent is on: its logo, its name,
// and a mark for where it stands. The command, what it is used for, the state in words and the
// adapter Postil keeps for it are the hover text. One that is not installed is dimmed. A custom
// agent also has Edit and Remove; the last tile adds one.
export function agentTiles(
  agents,
  { disabled = false, formOpen = false, addKey, onToggle, onEdit, onRemove, onAdd },
) {
  const node = el("div", "tiles agent-tiles");
  for (const agent of agents) {
    const state = agentState(agent);
    const box = el("div", `agent-tile ${state.kind}`);

    // Keys of per-agent controls hold a `/`, which no fixed key does, so an agent named "add"
    // cannot take the key of the Add agent button.
    const tile = toggleSwitch(
      `enable/${agent.name}`,
      agent.enabled,
      () => onToggle(agent, !agent.enabled),
      {
        label: agent.name,
        // An agent that is not installed cannot be turned on; one already on stays shown so it
        // can be turned off.
        disabled: disabled || (!agent.found && !agent.enabled && !agent.pendingCheck),
      },
    );
    tile.className = "tile";
    const used = agent.usage ? agent.usage[0].toUpperCase() + agent.usage.slice(1) : "";
    const where = agent.found ? `${state.label}: ${agent.found}` : state.label;
    box.title = [agent.name, used, where, agent.command, ...adapterLines(agent)]
      .filter(Boolean)
      .join("\n");
    tile.append(
      agentLogoIcon(agent.name) ?? uiIcon("terminal"),
      el("span", "tile-name", agent.name),
    );
    box.append(tile, stateMark(state));
    if (!agent.builtIn) {
      const { name } = agent;
      const off = { disabled: disabled || formOpen };
      const actions = el("div", "agent-tile-actions");
      actions.append(
        iconControl("pencil", `Edit ${name}`, `edit/${name}`, () => onEdit(agent), off),
        iconControl("trash", `Remove ${name}`, `remove/${name}`, () => onRemove(agent), off),
      );
      box.append(actions);
    }

    node.append(box);
  }

  const add = controlButton("", addKey, onAdd, "tile is-add");
  add.append(uiIcon("plus"), el("span", "tile-name", "Add agent"));
  add.disabled = disabled || formOpen;
  node.append(add);

  return node;
}

// Looks for installed agents again, or says that it is looking.
export function rescanButton(key, onRescan, { scanning, disabled = scanning }) {
  const label = scanning ? "Looking for installed agents…" : "Look for installed agents again";

  return iconControl("refresh", label, key, onRescan, {
    disabled,
    className: scanning ? "is-busy" : "",
  });
}

// The choices of a model select, as `[value, label]` pairs: "Agent default" (value "") first,
// then the models `report` (the agent's reply of api/agents/models) offers. The `saved` model
// is always among them, so a redraw while the agent is asked, or after it failed to answer,
// never drops it; one the agent answered without is marked as no longer offered.
export function modelSelectOptions(report, saved) {
  const options = [["", "Agent default"]];
  if (report?.status !== "ready") {
    if (saved !== null) options.push([saved, saved]);

    return options;
  }

  options.push(...report.options.map((option) => [option.value, option.name]));
  if (saved !== null && !report.options.some((option) => option.value === saved)) {
    options.push([saved, `${saved} (not offered)`]);
  }

  return options;
}

// `select` drawn as text with a chevron after it, as a row of a slot card shows its agent and
// model. The select is laid, transparent, over the text: it keeps the keyboard, the native
// menu, its label and its `data-key`. A value of "" (none, or the agent's default) is muted.
export function picker(select) {
  select.className = "picker-select";
  const text = el("span", "picker-text");
  const node = el("span", "picker");
  const show = () => {
    text.textContent = select.selectedOptions[0]?.text ?? "";
    node.classList.toggle("muted", select.value === "");
    node.title = text.textContent;
  };
  // Shows the choice at once, before the save that follows it redraws the dialog.
  select.addEventListener("change", show);
  show();
  node.append(text, select);

  return node;
}

// A picker of `slot`'s model, among those `report` says its agent offers, with a dim line
// under it while the agent is asked or when it could not say. `choose` gets the model id, or
// null for the agent's default. `of` names the slot among others, which may have the same agent.
export function modelSelect(key, slot, report, choose, { disabled = false, of = "" } = {}) {
  const node = el("div", "model-select");
  const options = modelSelectOptions(report, slot.model);
  const select = selectBox(
    key,
    `Model for ${of ? `${of}, ${slot.name}` : slot.name}`,
    options,
    slot.model ?? "",
    (value) => choose(value || null),
    { disabled },
  );
  node.append(picker(select));
  if (report?.status === "loading") {
    node.append(el("span", "settings-hint model-hint", `Asking ${slot.name} for its models…`));
  } else if (report?.status === "failed") {
    const hint = el("span", "settings-hint model-hint", report.error);
    hint.title = report.error;
    node.append(hint);
  }

  return node;
}

// A picker of the effort a job runs at, among the levels `report` says `slot`'s model offers:
// "Auto", what the settings' `word` for the job comes to, or one exact level. `slot` is
// `{ name, model, effort }`, its `effort` the level picked or null; `choose` gets the level, or
// null for Auto. A model with no effort setting says so in its place.
export function effortSelect(key, slot, report, word, choose, { disabled = false, of = "" } = {}) {
  const node = el("div", "model-select effort-select");
  const options = effortOptions(effortView(report, slot.model), word, slot.effort);
  if (!options) {
    node.append(el("span", "effort-none", "No effort setting"));

    return node;
  }

  const select = selectBox(
    key,
    `Effort for ${of ? `${of}, ${slot.name}` : slot.name}`,
    options,
    slot.effort ?? "",
    (value) => choose(value || null),
    { disabled },
  );
  const shown = picker(select);
  shown.classList.toggle("is-picked", Boolean(slot.effort));
  node.append(shown);

  return node;
}

// The agent cell of a slot row: the agent's logo, then `name`, an element.
function agentCell(agentName, name) {
  const node = el("span", "slot-agent");
  const logo = agentName ? agentLogoIcon(agentName) : null;
  if (logo) node.append(logo);
  node.append(name);

  return node;
}

// The agent cell of a slot row whose agent is not picked there: its logo and its name, cut to
// its column, with a tooltip that shows it whole.
function slotAgentName(name) {
  const node = agentCell(name, el("span", "slot-agent-name", name));
  node.title = name;
  return node;
}

// One slot, the agent notes are sent to by default, and its model, as the one row of a slot
// card: a muted arrow in the lead column, the agent picker, and the model picker to the card's
// edge (this row has no buttons). `key` names the agent select; the model select is
// `${key}-model`. `slot` is the chosen slot or null, `label` the picker's name and
// `emptyLabel` what no choice says. `onAgent` gets a name, or null for none.
export function agentSlotControl(
  key,
  settings,
  models,
  {
    slot = settings.agent,
    label = "Send notes to",
    emptyLabel = "None",
    disabled = false,
    onAgent,
    onModel,
  },
) {
  const enabled = settings.enabledAgents;
  const none = enabled.length ? emptyLabel : "Turn on an agent first";
  const options = [["", none], ...enabled.map((name) => [name, name])];
  const chosen = slot ?? null;
  const agent = selectBox(
    key,
    label,
    options,
    chosen?.name ?? "",
    (name) => onAgent(name || null),
    { disabled: disabled || enabled.length === 0 },
  );
  const lead = el("span", "slot-lead", "→");
  lead.setAttribute("aria-hidden", "true");
  const row = el("div", "slot-row send");
  row.append(lead, agentCell(chosen?.name, picker(agent)));
  if (chosen) {
    row.append(modelSelect(`${key}-model`, chosen, models[chosen.name], onModel, { disabled }));
  }

  const node = el("div", "slot-card");
  node.append(row);

  return node;
}

// A labelled field of a dialog's form, `input` under its name `label`: it shows `value`, and each
// change goes to `type`. `key` is its `data-key`.
export function formField(label, key, input, { value, placeholder, type }) {
  input.value = value;
  input.placeholder = placeholder;
  input.dataset.key = key;
  input.addEventListener("input", () => type(input.value));
  const wrap = el("label", "agent-field");
  wrap.append(el("span", "settings-hint", label), input);

  return wrap;
}

// A one-line text box for `formField`, which neither completes nor spell-checks: what goes in it is
// a name, a command or a key.
export function plainInput(type = "text") {
  const input = el("input", "field");
  input.type = type;
  input.spellcheck = false;
  input.autocomplete = "off";

  return input;
}

// Has Escape in the form `node` close the form (`onCancel`), not the dialog; one cancelling an
// input method's candidate is the method's.
export function escapeCloses(node, onCancel) {
  node.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || isComposing(event)) return;

    event.preventDefault();
    event.stopPropagation();
    onCancel();
  });
}

export function customAgentForm(form, { onSubmit, onCancel }) {
  // A submit button, so Enter in either field submits: a form with two fields submits on
  // Enter only when it has one.
  const submit = el("button", "button primary", form.previous === null ? "Add" : "Save");
  submit.type = "submit";
  submit.dataset.key = "form-save";
  const node = el("form", "agent-form");
  const field = (label, name, placeholder) =>
    formField(label, `form-${name}`, plainInput(), {
      value: form[name],
      placeholder,
      type: (text) => {
        form[name] = text;
      },
    });
  node.append(
    field("Name", "name", "My agent"),
    field("Command that starts it as an ACP server", "command", "my-agent --acp"),
  );
  if (form.error) node.append(el("p", "form-error", form.error));
  const actions = el("div", "settings-actions");
  actions.append(controlButton("Cancel", "form-cancel", onCancel), submit);
  node.append(actions);
  node.addEventListener("submit", (event) => {
    event.preventDefault();
    onSubmit();
  });
  escapeCloses(node, onCancel);

  return node;
}

// The reviewers in order as rows of a slot card, each with its number, agent, model picker
// (`models` are the agents' reports, by name) and buttons, and a last row whose button opens
// `menu` (a `dialogMenu`) on the enabled agents to add one.
export function reviewerControls(
  settings,
  models,
  { disabled = false, menu, quotaBadge, onMove, onRemove, onAdd, onModel },
) {
  const list = el("ol", "reviewer-list");
  settings.reviewers.forEach((slot, index) => {
    const { name } = slot;
    const model = modelSelect(
      `reviewer-model-${index}`,
      slot,
      models[name],
      (chosen) => onModel(index, chosen),
      { disabled, of: `reviewer ${index + 1}` },
    );

    // A move the row cannot make is not shown; `impossible` hides it and keeps its place, so
    // the buttons of every row stay in one column.
    const move = (icon, way, step, atEnd) => {
      const run = () => onMove(index, step);
      const button = iconControl(icon, `Move ${name} ${way}`, `${way}-${index}`, run, {
        disabled: disabled || atEnd,
      });
      button.classList.toggle("impossible", atEnd);

      return button;
    };
    const up = move("arrowUp", "up", -1, index === 0);
    const down = move("arrowDown", "down", 1, index === settings.reviewers.length - 1);
    const drop = () => onRemove(index);
    const remove = iconControl("close", `Remove ${name} as a reviewer`, `unreview-${index}`, drop, {
      disabled,
    });
    list.append(slotRow(index, name, model, [up, down, remove]));
  });

  const card = el("div", "slot-card");
  const adding = { disabled, menu, quotaBadge, onAdd };
  card.append(list, slotAddRow("reviewer-add", "Add reviewer", settings.enabledAgents, adding));

  return card;
}

// Row `index` of a slot card: its number, its agent `name`, its `model` picker and its `buttons`.
function slotRow(index, name, model, buttons) {
  const actions = el("div", "slot-actions");
  actions.append(...buttons);
  const row = el("li", "slot-row");
  row.append(el("span", "slot-lead", `${index + 1}.`), slotAgentName(name), model, actions);

  return row;
}

// The last row of a slot card (the reviewers'): "+ `label`", which opens
// `menu` under itself on the `enabled` agents, each with its logo; `onAdd` gets the one chosen.
// `key` is the button's, which gets the focus back when the menu closes. With no agent turned
// on it is disabled, and its tooltip says why.
function slotAddRow(key, label, enabled, { disabled, menu, quotaBadge, onAdd }) {
  const add = controlButton(
    "",
    key,
    () => {
      const { left, bottom } = add.getBoundingClientRect();
      const actions = enabled.map((name) => ({
        label: name,
        icon: agentLogoIcon(name),
        badge: quotaBadge?.(name) ?? null,
        run: () => onAdd(name),
      }));
      menu.open(left, bottom + 4, actions, key);
    },
    "slot-add",
  );
  add.setAttribute("aria-haspopup", "menu");
  add.setAttribute("aria-label", label);
  add.append(el("span", "slot-lead", "+"), el("span", "", label));
  add.disabled = disabled || enabled.length === 0;
  if (enabled.length === 0) add.title = "Turn on an agent first";
  const row = el("div", "slot-row");
  row.append(add);

  return row;
}

// The page's menu (context-menu.js) for a modal dialog's controls. A modal dialog makes all
// outside it inert, the window's own menu (#context-menu) and a popover over the dialog
// included (WebKit, probed 2026-11-26), so the dialog holds a menu of its own: it keeps
// `element` as its last child across redraws.
export function dialogMenu(dialogEl) {
  const element = el("div", "context-menu");
  element.setAttribute("role", "menu");
  element.setAttribute("aria-label", "Agents");
  element.tabIndex = -1;
  element.hidden = true;
  let returnKey = "reviewer-add";
  // When the menu closes with the focus in it, the focus goes back to the button that opened
  // it, found by its key, since a redraw may have replaced the button meanwhile.
  const back = { focus: () => restoreDialogFocus(dialogEl, returnKey) };
  const menu = contextMenu({ menuEl: element, codeEl: back });
  dialogEl.addEventListener("close", menu.close);

  return {
    element,
    open(x, y, actions, focusKey = "reviewer-add") {
      returnKey = focusKey;
      menu.open(x, y, actions);
    },
  };
}

// Whether `node` is a field typed in that has a caret: a text area, or a text or password
// input (a checkbox's `setSelectionRange` throws).
function hasCaret(node) {
  return (
    node instanceof HTMLTextAreaElement ||
    (node instanceof HTMLInputElement && ["text", "password"].includes(node.type))
  );
}

// What a full redraw of `dialogEl` must give back, for `restoreDialogFocus`: the `key` of the
// control to focus, `focusNext` when given, else the one focused now; and, for a field typed
// in, where its caret is (`selection`): a poll's redraw must not move it.
export function dialogFocus(dialogEl, focusNext = null) {
  const active = document.activeElement;
  const key = focusNext ?? (dialogEl.contains(active) ? active.dataset.key : undefined);
  const selection =
    hasCaret(active) && active.dataset.key === key
      ? { start: active.selectionStart, end: active.selectionEnd }
      : null;

  return { key, selection };
}

// Puts `panel` in `dialogEl` in place of the one drawn before, and keeps `menu` (a
// `dialogMenu`) after it, so an open menu keeps the focus.
export function replacePanel(dialogEl, panel, menu) {
  if (dialogEl.contains(menu.element)) dialogEl.firstElementChild.replaceWith(panel);
  else dialogEl.replaceChildren(panel, menu.element);
}

// Restores focus inside `dialogEl` after a full redraw, using each control's `data-key`;
// a field with a caret gets back `selection` (`{ start, end }`, as it was before the redraw),
// else the caret at the end.
export function restoreDialogFocus(dialogEl, focusedKey, selection = null) {
  if (!focusedKey) return;

  const target = dialogEl.querySelector(`[data-key="${CSS.escape(focusedKey)}"]`);
  const enabled = "button:not(:disabled), select:not(:disabled), input:not(:disabled)";
  if (target && !target.disabled) {
    target.focus();
    // A text field redrawn while typed in keeps the caret where it was, or at the end of
    // what was typed when that is unknown.
    if (hasCaret(target)) {
      const length = target.value.length;
      const start = Math.min(selection?.start ?? length, length);
      target.setSelectionRange(start, Math.min(selection?.end ?? length, length));
    }
  } else (target?.parentElement?.querySelector(enabled) ?? dialogEl).focus();
}
