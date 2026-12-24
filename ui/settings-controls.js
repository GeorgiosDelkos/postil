// Shared controls for the Settings dialog and the Startup Wizard: the segmented control, font
// stepper, switch, agent tiles, custom agent form, and reviewer list. Both views use the same
// markup and rules (settings.js) so settings look and behave identically in both places.

import { contextMenu } from "./context-menu.js";
import { el, isComposing, radioArrowKeys } from "./dom.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { effortOptions, effortView } from "./effort.js";
import { agentState, sameJson } from "./settings.js";

// How long a dialog waits before asking again while the agent scan runs. Arbitrary: short
// enough that the list appears as soon as the scan ends, long enough not to busy the process.
export const SCAN_POLL_MS = 250;

export const THEMES = [
  ["system", "System", "monitor"],
  ["light", "Light", "sun"],
  ["dark", "Dark", "moon"],
];

export async function fetchSettingsJson(route = "api/settings", init = undefined) {
  const response = await fetch(route, init);
  const text = await response.text();
  if (!response.ok) throw new Error(text);

  return JSON.parse(text);
}

export function controlButton(text, key, onClick, className = "button") {
  const node = el("button", className, text);
  node.type = "button";
  // Its key is its focus key too: a view drawn again gives a focused control's focus back to
  // the one drawn in its place (`keepFocus`).
  node.dataset.key = key;
  node.dataset.focusKey = key;
  // WebKit's Tab skips a button that does not say so.
  node.tabIndex = 0;
  node.addEventListener("click", onClick);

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

// Choices as tiles, one of them lit: `options` are `[value, label, icon]` each.
export function tileChoice(key, options, current, choose, { disabled = false, label } = {}) {
  const node = el("div", "tiles");
  node.setAttribute("role", "radiogroup");
  if (label) node.setAttribute("aria-label", label);
  const radios = options.map(([value, text, icon]) => {
    const tile = controlButton("", `${key}-${value}`, () => choose(value), "tile");
    tile.setAttribute("role", "radio");
    tile.setAttribute("aria-checked", String(value === current));
    tile.disabled = disabled;
    tile.append(uiIcon(icon), el("span", "tile-name", text));

    return tile;
  });
  radioArrowKeys(radios);
  node.append(...radios);

  return node;
}

// A row of mutually exclusive choices, as macOS draws a segmented control. `options` are
// `[value, label]` each, or `[value, label, true]` for one that is off; `label` names the row.
export function segmented(key, options, current, choose, { disabled = false, label } = {}) {
  const node = el("div", "segmented");
  node.setAttribute("role", "radiogroup");
  if (label) node.setAttribute("aria-label", label);
  const radios = [];
  for (const [value, text, off = false] of options) {
    const option = controlButton(text, `${key}-${value}`, () => choose(value), "segment");
    option.setAttribute("role", "radio");
    option.setAttribute("aria-checked", String(value === current));
    option.disabled = disabled || off;
    radios.push(option);
    node.append(option);
  }

  radioArrowKeys(radios);

  return node;
}

export function fontStepper(size, [smallest, largest], onStep, { disabled = false } = {}) {
  const stepper = el("div", "stepper");
  const step = (icon, key, label, by) => {
    const button = controlButton("", key, () => onStep(by), "icon-button");
    button.append(uiIcon(icon));
    button.title = label;
    button.setAttribute("aria-label", label);

    return button;
  };
  const smaller = step("minus", "font-smaller", "Smaller", -1);
  const larger = step("plus", "font-larger", "Larger", 1);
  smaller.disabled = disabled || size <= smallest;
  larger.disabled = disabled || size >= largest;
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
// and a mark for where it stands. The command, what it is used for and the state in words are
// the hover text. One that is not installed is dimmed. A custom agent also has Edit and Remove;
// the last tile adds one.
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
    box.title = [used, agent.found ? `${state.label}: ${agent.found}` : state.label, agent.command]
      .filter(Boolean)
      .join("\n");
    tile.append(
      agentLogoIcon(agent.name) ?? uiIcon("terminal"),
      el("span", "tile-name", agent.name),
    );
    box.append(tile, stateMark(state));
    if (!agent.builtIn) {
      const action = (icon, label, key, run) => {
        const button = controlButton("", key, run, "icon-button");
        button.append(uiIcon(icon));
        button.title = label;
        button.setAttribute("aria-label", label);
        button.disabled = disabled || formOpen;
        button.tabIndex = 0;

        return button;
      };
      const actions = el("div", "agent-tile-actions");
      actions.append(
        action("pencil", `Edit ${agent.name}`, `edit/${agent.name}`, () => onEdit(agent)),
        action("trash", `Remove ${agent.name}`, `remove/${agent.name}`, () => onRemove(agent)),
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
  const button = controlButton("", key, onRescan, `icon-button${scanning ? " is-busy" : ""}`);
  button.append(uiIcon("refresh"));
  button.title = scanning ? "Looking for installed agents…" : "Look for installed agents again";
  button.setAttribute("aria-label", button.title);
  button.disabled = disabled;

  return button;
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
export function slotAgentName(name) {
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

// How long a dialog waits before asking again for an agent whose probe failed (one not signed
// in yet, say): the process probes a failed agent again only after 5 s (src/models.rs,
// FAILED_TTL), so asking sooner would only get the same failure.
const FAILED_POLL_MS = 5000;

// The models of a dialog's enabled agents, from api/agents/models, for its model selects. It
// asks again every SCAN_POLL_MS while an agent is being asked, after FAILED_POLL_MS while one
// failed, and asks anew when the agents asked for change (`request`). `onChange(models)` gets
// the reports by agent name whenever a reply changes them; `onError(error)` a request that
// failed.
export function modelReports({ onChange, onError }) {
  let asked = null;
  let timer = null;
  let models = {};

  // Counts requests, so the reply of one that a newer request replaced is dropped.
  let generation = 0;
  let failedRetries = 0;
  let pending = null;
  const MAX_FAILED_RETRIES = 6;
  const hasDoc = typeof document !== "undefined";

  function onVisible() {
    if (!hasDoc || document.hidden || !pending) return;

    const { body, id } = pending;
    pending = null;
    document.removeEventListener?.("visibilitychange", onVisible);
    if (id === generation) void poll(body, id);
  }

  function clearPending() {
    clearTimeout(timer);
    timer = null;
    if (pending && hasDoc) document.removeEventListener?.("visibilitychange", onVisible);
    pending = null;
  }

  function deferUntilVisible(body, id) {
    if (!pending && hasDoc) document.addEventListener?.("visibilitychange", onVisible);
    pending = { body, id };
    timer = null;
  }

  function schedule(body, id, delay) {
    clearPending();
    if (hasDoc && document.hidden) {
      deferUntilVisible(body, id);
      return;
    }
    timer = setTimeout(() => {
      timer = null;
      if (id !== generation) return;

      if (hasDoc && document.hidden) {
        deferUntilVisible(body, id);

        return;
      }

      void poll(body, id);
    }, delay);
  }

  async function poll(body, id) {
    try {
      const reply = await fetchSettingsJson("api/agents/models", { method: "POST", body });
      if (id !== generation) return;

      const changed = !sameJson(reply.models, models);
      models = reply.models;
      // One whose effort could not be read is asked again too, as a failed agent is.
      const unread = (report) => Object.values(report.effort ?? {}).includes(null);
      const failed = Object.values(models).some(
        (report) => report.status === "failed" || unread(report),
      );
      if (reply.loading) {
        failedRetries = 0;
        schedule(body, id, SCAN_POLL_MS);
      } else if (failed && failedRetries < MAX_FAILED_RETRIES) {
        const delay = FAILED_POLL_MS * Math.min(1 << failedRetries, 12);
        failedRetries += 1;
        schedule(body, id, delay);
      }

      if (changed) onChange(models);
    } catch (error) {
      if (id !== generation) return;
      asked = null;
      onError(error);
    }
  }

  return {
    get models() {
      return models;
    },
    // Asks for the models of `settings`' enabled agents, its custom agents as they are (saved
    // or not), unless the last request asked for the same. `effortOf`, the models whose effort
    // levels are shown too (`effortAsk`): each is asked of the agent, so only those in sight.
    request(settings, effortOf = {}) {
      const agents = settings.enabledAgents;
      const body = JSON.stringify({
        agents,
        customAgents: settings.customAgents,
        effortOf,
      });
      if (body === asked) return;

      asked = body;
      generation += 1;
      failedRetries = 0;
      clearPending();
      if (agents.length > 0) void poll(body, generation);
    },
    // Forgets what was asked and stops asking, so the next request asks again: after a
    // rescan, or when the dialog closes.
    reset() {
      asked = null;
      generation += 1;
      failedRetries = 0;
      clearPending();
    },
  };
}

export function customAgentForm(form, { onSubmit, onCancel }) {
  // A submit button, so Enter in either field submits: a form with two fields submits on
  // Enter only when it has one.
  const submit = el("button", "button primary", form.previous === null ? "Add" : "Save");
  submit.type = "submit";
  submit.dataset.key = "form-save";
  const node = el("form", "agent-form");
  const field = (label, key, value, placeholder) => {
    const wrap = el("label", "agent-field");
    const input = el("input", "field");
    input.type = "text";
    input.value = value;
    input.placeholder = placeholder;
    input.dataset.key = key;
    input.spellcheck = false;
    input.autocomplete = "off";
    input.addEventListener("input", () => {
      form[key === "form-name" ? "name" : "command"] = input.value;
    });
    wrap.append(el("span", "settings-hint", label), input);

    return wrap;
  };
  node.append(
    field("Name", "form-name", form.name, "My agent"),
    field(
      "Command that starts it as an ACP server",
      "form-command",
      form.command,
      "my-agent --acp",
    ),
  );
  if (form.error) node.append(el("p", "form-error", form.error));
  const actions = el("div", "settings-actions");
  actions.append(controlButton("Cancel", "form-cancel", onCancel), submit);
  node.append(actions);
  node.addEventListener("submit", (event) => {
    event.preventDefault();
    onSubmit();
  });
  // Escape in the form closes the form, not the dialog; one cancelling an input method's
  // candidate is the method's.
  node.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || isComposing(event)) return;

    event.preventDefault();
    event.stopPropagation();
    onCancel();
  });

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
    const agent = slotAgentName(name);
    const model = modelSelect(
      `reviewer-model-${index}`,
      slot,
      models[name],
      (chosen) => onModel(index, chosen),
      { disabled, of: `reviewer ${index + 1}` },
    );
    const action = (icon, label, key, run) => {
      const button = controlButton("", key, run, "icon-button");
      button.append(uiIcon(icon));
      button.title = label;
      button.setAttribute("aria-label", label);

      return button;
    };
    const up = action("arrowUp", `Move ${name} up`, `up-${index}`, () => onMove(index, -1));
    const down = action("arrowDown", `Move ${name} down`, `down-${index}`, () => onMove(index, 1));
    const remove = action("close", `Remove ${name} as a reviewer`, `unreview-${index}`, () =>
      onRemove(index),
    );

    // A move the row cannot make is not shown; `impossible` hides it and keeps its place, so
    // the buttons of every row stay in one column.
    const first = index === 0;
    const last = index === settings.reviewers.length - 1;
    up.classList.toggle("impossible", first);
    down.classList.toggle("impossible", last);
    up.disabled = disabled || first;
    down.disabled = disabled || last;
    remove.disabled = disabled;
    // WebKit's Tab skips buttons under macOS's default keyboard navigation; tabIndex 0 puts
    // them in the order.
    up.tabIndex = down.tabIndex = remove.tabIndex = 0;
    const actions = el("div", "slot-actions");
    actions.append(up, down, remove);
    const row = el("li", "slot-row");
    row.append(el("span", "slot-lead", `${index + 1}.`), agent, model, actions);
    list.append(row);
  });

  const card = el("div", "slot-card");
  const adding = { disabled, menu, quotaBadge, onAdd };
  card.append(list, slotAddRow("reviewer-add", "Add reviewer", settings.enabledAgents, adding));

  return card;
}

// The last row of a slot card (the reviewers', a capability tier's): "+ `label`", which opens
// `menu` under itself on the `enabled` agents, each with its logo; `onAdd` gets the one chosen.
// `key` is the button's, which gets the focus back when the menu closes. With no agent turned
// on it is disabled, and its tooltip says why.
export function slotAddRow(key, label, enabled, { disabled, menu, quotaBadge, onAdd }) {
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
  // In the Tab order, which WebKit leaves buttons out of (see the reviewers' buttons).
  add.tabIndex = 0;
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
