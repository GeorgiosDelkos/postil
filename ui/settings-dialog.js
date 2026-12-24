// The settings dialog: draws `api/settings` and saves every change as it is made, so there is
// no Save button and nothing to lose by closing. The rules for each change are in
// settings.js; the Rust process checks them again and owns the file (src/settings.rs).
//
// The dialog is redrawn whole after every change: it has a few dozen controls, so a redraw
// costs nothing noticeable, and one drawing function is easier to keep right than updates by
// hand. The control that had the focus gets it back by its `data-key`.

import { asCloseButton, composingGate, el, isComposing } from "./dom.js";
import { showError } from "./toast.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import {
  EFFORT_JOBS,
  EFFORT_WORDS,
  effortAsk,
  effortView,
  effortWord,
  modelsInUse,
  setEffortWord,
} from "./effort.js";
import { memoryBackendSummary } from "./hub.js";
import {
  SCAN_POLL_MS,
  THEMES,
  agentSlotControl,
  agentTiles,
  controlButton,
  customAgentForm,
  dialogFocus,
  dialogMenu,
  fetchSettingsJson,
  fontStepper,
  modelReports,
  modelSelect,
  replacePanel,
  restoreDialogFocus,
  rescanButton,
  reviewerControls,
  rowCard,
  segmented,
  selectBox,
  settingRow,
  settingSection,
  slotAddRow,
  slotAgentName,
  stateMark,
  tileChoice,
  toggleSwitch,
} from "./settings-controls.js";
import {
  CAPABILITY_TIERS,
  addReviewer,
  addTierSlot,
  agentRows,
  canSetUp,
  lanesOf,
  memoryState,
  moveReviewer,
  removeCustomAgent,
  removeReviewer,
  removeTierSlot,
  sameJson,
  saveCustomAgent,
  setAgent,
  setAgentModel,
  setAnalyzer,
  setAnalyzerModel,
  setAgentMemory,
  autopilotOf,
  setAutoTriage,
  setIssueEvalIntervalHours,
  updateAutopilot,
  dailyLimits,
  checkedRepositories,
  setCheckCommands,
  setEnabled,
  setHardHumanGate,
  setReviewerModel,
  setTierSlotModel,
  tiersOf,
} from "./settings.js";

// Returns the `{ settings }` update to persist when the Settings dialog closes with an
// uncommitted Autopilot label draft, or `null` when unchanged, locked, or missing settings.
export function pendingImplLabelSave(draft, view, isLocked) {
  if (draft === null || isLocked || !view?.settings) return null;

  const trimmed = draft.trim();
  const current = view.settings.autopilot?.autoImplementLabel ?? "";
  if (trimmed === current) return null;

  return updateAutopilot(view.settings, { autoImplementLabel: trimmed || null });
}

// `apply` is called with the settings in effect whenever they change (and once on opening),
// so the page can follow them. `openWizard` opens the startup wizard. Closing gives the focus
// back to where it was when the dialog opened, as `<dialog>` does: a note being written keeps it.
export function settingsDialog(dialogEl, { apply, openWizard, quotaBadge, onMemoryChanged }) {
  // The menu of agents that "+ Add reviewer" opens.
  const agentMenu = dialogMenu(dialogEl);
  const ui = {
    // The reply of api/settings, or null before the first one.
    view: null,
    // The page shown, kept while the window lives.
    section: "look",
    // The custom agent form: { previous, name, command, error }, `previous` null for a new one.
    form: null,
    // A refusal or failure to show in the footer, or null.
    error: null,
    // Shown in the footer after a save, until the next change.
    saved: false,
    confirmReset: false,
    // Saves run one after another, in the order the changes were made.
    queue: Promise.resolve(),
    // Saves not answered yet. While there are any, the settings on screen are ahead of the
    // process's: they hold changes still waiting to be saved.
    pending: 0,
    // Saves started so far. A reply asked for before the latest one started may have read the
    // file before that save wrote it.
    saves: 0,
    // The control to focus after the next redraw, when it is not the one focused now.
    focusNext: null,
    // Whether an agent scan runs. The agents of the last scan stay listed meanwhile, so the
    // dialog does not jump.
    scanning: false,
    // Whether this dialog started the hippius-mem set up that runs, so that its success turns
    // team memory on: on by default once ready (docs/review-assist.md, "Finding and setting
    // it up").
    settingUp: false,
    // Inline hippius-mem paid S3 upgrade or invite-bundle form: null,
    // { kind: "s3", ... } or { kind: "join", bundle }.
    memoryForm: null,
    // The Autopilot label being typed, until its change saves it; null when none is. Kept
    // here so a redraw meanwhile (a model report, a poll) does not drop it.
    implLabelDraft: null,
    // The check commands being typed, likewise, by repository path.
    checkDrafts: {},
    // The settings last given to `apply`, as JSON: the page follows a reply that differs from
    // them, not from the ones on screen, which a save shows before its reply. Nor from the
    // page's own, which hold the wizard's draft while it previews one: a reply that changes
    // nothing (a poll while hippius-mem is checked) must leave that preview.
    applied: null,
    pollTimer: null,
  };

  // The enabled agents' models, for the model selects. Asked for only while the dialog is
  // open: loading the settings at start-up must not start every agent.
  const models = modelReports({
    onChange: () => {
      if (dialogEl.open) render();
    },
    onError: fail,
  });

  // Asks for the models of the settings on screen, and on the Models page for their effort.
  function askModels() {
    const { settings } = ui.view;
    models.request(settings, ui.section === "models" ? effortAsk(modelsInUse(settings)) : {});
  }

  // Takes a reply of api/settings, asked for when `ui.saves` was `sent`. Its settings and
  // revision replace the ones on screen only when no save is waiting and none started since
  // it was asked for: until then the screen holds changes the reply may not know of (the
  // process answers several requests at once, so a read sent first can be answered last), and
  // the next change must start from them, or a quick second change would undo the first.
  //
  // While a scan, or a check or set up of hippius-mem, runs, the reply is asked for again
  // shortly; a reply that changes nothing is not drawn, since a redraw replaces every control
  // and a click pressed on one of them and released on its replacement does nothing.
  function show(view, sent = ui.saves) {
    const ahead = (ui.pending > 0 || sent !== ui.saves) && ui.view !== null;
    const scanning = view.agents === null;
    const settingsJson = JSON.stringify(view.settings);
    const prevMemoryJson = ui.view ? JSON.stringify(ui.view.memory) : null;
    const next = {
      ...view,
      settings: ahead ? ui.view.settings : view.settings,
      revision: ahead ? ui.view.revision : view.revision,
      agents: scanning ? (ui.view?.agents ?? null) : view.agents,
    };
    const unchanged = scanning === ui.scanning && sameJson(next, ui.view);
    const settingsChanged = !ahead && settingsJson !== ui.applied;
    const memoryChanged = JSON.stringify(next.memory) !== prevMemoryJson;
    ui.view = next;
    ui.scanning = scanning;
    if (settingsChanged) {
      ui.applied = settingsJson;
      apply(view.settings);
    }

    if (memoryChanged) onMemoryChanged?.(next.memory);
    if (dialogEl.open && !view.problem) askModels();
    clearTimeout(ui.pollTimer);
    if ((scanning || view.memory.pending) && (dialogEl.open || view.memory.pending)) {
      ui.pollTimer = setTimeout(() => refresh().catch(fail), SCAN_POLL_MS);
    }

    if (!unchanged && dialogEl.open) render();
    const setupEnded = ui.settingUp && ["succeeded", "failed"].includes(view.memory.setup?.status);
    if (!setupEnded) return;

    ui.settingUp = false;
    const ready = view.memory.setup.status === "succeeded" && view.memory.state?.kind === "ready";
    if (ready && !locked() && !ui.view.settings.agentMemory) {
      void save(setAgentMemory(ui.view.settings, true, view.memory.state));
    }
  }

  function fail(error) {
    const message = String(error.message ?? error);
    ui.error = message;
    ui.saved = false;
    if (!dialogEl.open) showError(message);
    render();
  }

  async function refresh() {
    const sent = ui.saves;
    const view = await fetchSettingsJson();
    show(view, sent);

    return view;
  }

  // Shows `next` at once and saves it, after the saves before it. Resolves to whether it was
  // saved. A refusal shows why; once no other save waits, the saved settings come back.
  function save(next) {
    if (next.error) {
      fail(new Error(next.error));

      return Promise.resolve(false);
    }

    const preserveAutoMemory =
      Boolean(ui.view?.agentMemoryAuto) &&
      next.settings.agentMemory === ui.view.settings.agentMemory;
    const wireSettings = preserveAutoMemory
      ? { ...next.settings, agentMemory: null }
      : next.settings;
    ui.error = null;
    ui.saved = false;
    ui.pending += 1;
    ui.saves += 1;
    ui.view = {
      ...ui.view,
      settings: next.settings,
      agentMemoryAuto: preserveAutoMemory,
    };
    if (dialogEl.open) {
      askModels();
      render();
    }

    ui.queue = ui.queue.then(async () => {
      try {
        // The revision of the last reply: the file as this save expects to find it. A save
        // queued behind another gets the revision that one's reply brought.
        const body = JSON.stringify({ revision: ui.view.revision, settings: wireSettings });
        const reply = await fetchSettingsJson("api/settings", { method: "PUT", body });
        ui.pending -= 1;
        ui.saved = ui.pending === 0;
        // This save carried every change before it, so an earlier failure no longer holds.
        if (ui.saved) ui.error = null;
        // The file as this save left it, which the next save must name even while it waits.
        ui.view = { ...ui.view, revision: reply.revision };
        show(reply);

        return true;
      } catch (error) {
        ui.pending -= 1;
        fail(error);
        if (ui.pending === 0) await refresh().catch(() => {});

        return false;
      }
    });

    return ui.queue;
  }

  // ---- Drawing --------------------------------------------------------------------------

  // Redraws the dialog where it was: same scroll position, same focused control. When that
  // control is now disabled (+ at the largest size), the first enabled control beside it
  // takes the focus; when it is gone (a removed reviewer), the dialog does, so the keyboard
  // stays inside.
  const composition = composingGate(dialogEl, () => render());

  function render() {
    if (composition.held()) return;

    const focus = dialogFocus(dialogEl, ui.focusNext);
    ui.focusNext = null;
    const scrolled = dialogEl.querySelector(".settings-body")?.scrollTop ?? 0;
    replacePanel(dialogEl, panel(), agentMenu);
    const body = dialogEl.querySelector(".settings-body");
    body.scrollTop = scrolled;
    restoreDialogFocus(dialogEl, focus.key, focus.selection);
  }

  function panel() {
    const node = el("div", "settings-panel");
    const page = PAGES.find((each) => each.key === ui.section);
    const header = el("header", "settings-header");
    const title = el("h2", "settings-title", page.label);
    title.id = "settings-title";
    const nav = el("nav", "sheet-tabs settings-nav");
    nav.setAttribute("aria-label", "Settings");
    for (const { key, label, icon } of PAGES) {
      const link = controlButton("", `section-${key}`, () => goToSection(key), "icon-button");
      link.append(uiIcon(icon));
      link.title = label;
      link.setAttribute("aria-label", label);
      if (key === page.key) link.setAttribute("aria-current", "page");
      nav.append(link);
    }

    const close = asCloseButton(controlButton("", "close", () => dialogEl.close(), "icon-button"));
    header.append(title, nav, close);

    const body = el("div", "settings-body");
    if (!ui.view) body.append(el("p", "sheet-none", "Loading…"));
    else {
      if (ui.view.problem) body.append(problem());
      body.append(...page.draw());
    }

    node.append(header, body, footer());

    return node;
  }

  // The pages, in order: one shows at a time.
  const PAGES = [
    { key: "look", label: "Look", icon: "sun", draw: () => [appearance()] },
    { key: "agents", label: "Agents", icon: "users", draw: () => agents() },
    {
      key: "models",
      label: "Models",
      icon: "layers",
      draw: () => [capabilityTiers(), effortSettings()],
    },
    { key: "autopilot", label: "Autopilot", icon: "pilot", draw: () => autopilotSection() },
    { key: "memory", label: "Team memory", icon: "database", draw: () => [teamMemory()] },
  ];

  function goToSection(key) {
    if (!PAGES.some((page) => page.key === key)) return;
    if (key === ui.section) return;

    // A form begun on a page waits there, with what was typed in it.
    ui.section = key;
    ui.focusNext = `section-${key}`;
    if (ui.view && !ui.view.problem) askModels();
    render();
    dialogEl.querySelector(".settings-body").scrollTop = 0;
  }

  function problem() {
    const node = el("div", "settings-problem");
    node.setAttribute("role", "alert");
    node.append(el("p", "", ui.view.problem));
    if (!ui.view.file) return node;

    const actions = el("div", "settings-actions");
    if (ui.confirmReset) {
      actions.append(
        el("span", "settings-hint", "Replace the file with the defaults?"),
        controlButton("Cancel", "reset-cancel", () => {
          ui.confirmReset = false;
          render();
        }),
        controlButton("Reset", "reset-confirm", resetSettings, "button danger"),
      );
    } else {
      actions.append(
        controlButton("Reset to defaults…", "reset", () => {
          ui.confirmReset = true;
          render();
        }),
      );
    }

    node.append(actions);

    return node;
  }

  // Resets the file as the dialog shows it: changed since (by hand, or in another window),
  // it is refused, and the dialog shows the file as it is now.
  async function resetSettings() {
    ui.confirmReset = false;
    try {
      const body = JSON.stringify({ revision: ui.view.revision });
      ui.saves += 1;
      show(await fetchSettingsJson("api/settings/reset", { method: "POST", body }));
    } catch (error) {
      fail(error);
      await refresh().catch(() => {});
    }
  }

  // Controls are off while the file cannot be saved over: a change would only be refused.
  const locked = () => Boolean(ui.view?.problem);

  function appearance() {
    const { settings } = ui.view;
    const size = settings.codeFontSize;
    const tabs = ui.view.tabWidths.map((width) => [width, String(width)]);
    const on = settings.reopenLastProject;
    const updates = settings.checkForUpdates;
    const set = (patch) => save({ settings: { ...ui.view.settings, ...patch } });
    const rows = [
      settingRow(
        "Code size",
        "The size of the code, in pixels",
        fontStepper(size, ui.view.fontSizes, (step) => set({ codeFontSize: size + step }), {
          disabled: locked(),
        }),
        { icon: "code" },
      ),
      settingRow(
        "Tab width",
        "Columns per tab character",
        segmented("tab", tabs, settings.tabWidth, (tabWidth) => set({ tabWidth }), {
          disabled: locked(),
          label: "Tab width",
        }),
        { icon: "arrowRight" },
      ),
      settingRow(
        "Reopen last project",
        "Instead of the projects, when Postil starts without a folder",
        toggleSwitch("reopen", on, () => set({ reopenLastProject: !on }), {
          label: "Reopen last project",
          disabled: locked(),
        }),
        { icon: "folder" },
      ),
      settingRow(
        "Check for updates",
        "Once a day, ask GitHub whether a newer Postil exists. Postil › Check for Updates… " +
          "asks either way",
        toggleSwitch("updates", updates, () => set({ checkForUpdates: !updates }), {
          label: "Check for updates",
          disabled: locked(),
        }),
        { icon: "arrowDown" },
      ),
    ];
    if (openWizard) {
      const launch = controlButton("Start", "run-wizard", () => {
        dialogEl.close();
        openWizard();
      });
      launch.disabled = locked();
      rows.push(
        settingRow("Setup", "Walk through agents, look and checks again", launch, {
          icon: "rocket",
        }),
      );
    }

    return settingSection(
      null,
      tileChoice("theme", THEMES, settings.theme, (theme) => set({ theme }), {
        disabled: locked(),
        label: "Theme",
      }),
      rowCard(...rows),
    );
  }

  function agents() {
    // Only before the first scan finished is there no list to show.
    if (ui.view.agents === null) {
      return [el("p", "sheet-none scanning", "Looking for installed agents…")];
    }

    const parts = [
      agentTiles(agentRows(ui.view.agents, ui.view.settings), {
        disabled: locked(),
        formOpen: ui.form !== null,
        addKey: "agent-add",
        onToggle: (agent, on) => save(setEnabled(ui.view.settings, agent.name, on)),
        onEdit: ({ name, command }) => openForm({ previous: name, name, command }),
        onRemove: ({ name }) => save(removeCustomAgent(ui.view.settings, name)),
        onAdd: () => openForm({ previous: null, name: "", command: "" }),
      }),
    ];
    if (ui.form) {
      parts.push(
        customAgentForm(ui.form, {
          onSubmit: submitAgentForm,
          onCancel: () => {
            ui.form = null;
            render();
          },
        }),
      );
    }

    parts.push(chosenAgent(), reviewers(), analyzer());

    return parts;
  }

  // One scan at a time: every click would start another login shell. Each Rescan button is
  // off from the click until the scan's result arrives. A rescan looks for hippius-mem again
  // too.
  async function rescanAgents() {
    ui.scanning = true;
    render();
    try {
      const sent = ui.saves;
      const view = await fetchSettingsJson("api/agents/rescan", { method: "POST" });

      // The rescan forgot every agent's models too: they are asked for again.
      models.reset();
      show(view, sent);
    } catch (error) {
      ui.scanning = false;
      fail(error);
    }
  }

  // Opens the custom agent form below the list, scrolled into view, on its name field.
  function openForm(form) {
    ui.form = { ...form, error: null };
    ui.error = null;
    render();
    const name = dialogEl.querySelector('[data-key="form-name"]');
    name.closest("form").scrollIntoView({ block: "nearest" });
    name.focus();
  }

  // The form stays open until the process accepts the agent, and shows its refusal: the
  // page's rules are a first check only (a pasted name with an unusual space passes them).
  async function submitAgentForm() {
    const form = ui.form;
    if (!form || form.submitting) return;

    const builtIn = ui.view.agents.filter((agent) => agent.builtIn).map((agent) => agent.name);
    const next = saveCustomAgent(ui.view.settings, form, form.previous, builtIn);
    if (next.error) {
      form.error = next.error;
      render();

      return;
    }

    form.submitting = true;
    render();
    try {
      const ok = await save(next);
      if (ui.form !== form) return;
      if (ok) {
        ui.form = null;
      } else {
        form.error = ui.error;
        ui.error = null;
      }
    } finally {
      form.submitting = false;
      render();
    }
  }

  // A card of slots under its name, what they are for as the name's hover text.
  function slotSection(label, hint, card) {
    const node = settingSection(label, card);
    node.firstChild.title = hint;
    return node;
  }

  function chosenAgent() {
    const control = agentSlotControl("agent", ui.view.settings, models.models, {
      disabled: locked(),
      onAgent: (name) => save(setAgent(ui.view.settings, name)),
      onModel: (model) => save(setAgentModel(ui.view.settings, model)),
    });
    return slotSection("Builds", "The agent your notes go to, and its model", control);
  }

  function analyzer() {
    const control = agentSlotControl("analyzer", ui.view.settings, models.models, {
      slot: ui.view.settings.analyzer,
      label: "Analyzer",
      emptyLabel: "Same as Builds",
      disabled: locked(),
      onAgent: (name) => save(setAnalyzer(ui.view.settings, name)),
      onModel: (model) => save(setAnalyzerModel(ui.view.settings, model)),
    });
    return slotSection("Draws the map", "Reads the repository and changes nothing", control);
  }

  function reviewers() {
    const control = reviewerControls(ui.view.settings, models.models, {
      disabled: locked(),
      menu: agentMenu,
      quotaBadge,
      onMove: (index, step) => {
        // The focus follows the reviewer it moved, so pressing again keeps moving it.
        ui.focusNext = `${step < 0 ? "up" : "down"}-${index + step}`;
        save(moveReviewer(ui.view.settings, index, step));
      },
      onRemove: (index) => save(removeReviewer(ui.view.settings, index)),
      onAdd: (name) => save(addReviewer(ui.view.settings, name)),
      onModel: (index, model) => save(setReviewerModel(ui.view.settings, index, model)),
    });
    return slotSection("Reviews", "Each one checks the agent's work, in this order", control);
  }

  function capabilityTiers() {
    const settings = ui.view.settings;
    const tiers = tiersOf(settings);
    const node = el("div", "settings-sections");
    for (const [tierKey, label, hint] of CAPABILITY_TIERS) {
      const slots = tiers[tierKey] ?? [];
      const card = el("div", "slot-card");
      const list = el("ol", "reviewer-list");
      slots.forEach((slot, index) => {
        const model = modelSelect(
          `tier-${tierKey}-model-${index}`,
          slot,
          models.models[slot.name],
          (chosen) => save(setTierSlotModel(ui.view.settings, tierKey, index, chosen)),
          { disabled: locked(), of: `${label} ${index + 1}` },
        );
        const remove = controlButton(
          "",
          `tier-${tierKey}-remove-${index}`,
          () => save(removeTierSlot(ui.view.settings, tierKey, index)),
          "icon-button",
        );
        remove.append(uiIcon("close"));
        remove.setAttribute("aria-label", `Remove ${slot.name} from ${label}`);
        remove.title = `Remove ${slot.name} from ${label}`;
        remove.disabled = locked();
        remove.tabIndex = 0;
        const actions = el("div", "slot-actions");
        actions.append(remove);
        const row = el("li", "slot-row");
        const lead = el("span", "slot-lead", `${index + 1}.`);
        row.append(lead, slotAgentName(slot.name), model, actions);
        list.append(row);
      });
      const addRow = slotAddRow(`tier-${tierKey}-add`, `Add to ${label}`, settings.enabledAgents, {
        disabled: locked(),
        menu: agentMenu,
        quotaBadge,
        onAdd: (name) => save(addTierSlot(ui.view.settings, tierKey, name)),
      });
      card.append(list, addRow);
      node.append(slotSection(label, hint, card));
    }

    return node;
  }

  // How hard each job is thought about, and what that comes to on the models in use.
  function effortSettings() {
    const { settings } = ui.view;
    const node = el("div", "settings-sections");
    const jobs = EFFORT_JOBS.map(([job, label, covers]) => {
      const words = segmented(
        `effort-${job}`,
        EFFORT_WORDS,
        effortWord(settings, job),
        (word) => save(setEffortWord(ui.view.settings, job, word)),
        { disabled: locked(), label: `Effort: ${label}` },
      );
      const row = settingRow(label, null, words);
      row.classList.add("effort-row");
      row.querySelector(".settings-label").append(el("small", "", covers));

      return row;
    });
    const hint = el(
      "p",
      "settings-hint effort-hint",
      "Normal is the model's own default. Light is one level below it, Deep one above.",
    );
    node.append(settingSection("Effort", rowCard(...jobs), hint));

    const used = modelsInUse(settings);
    if (used.length > 0) node.append(settingSection("On your models", effortTable(used)));

    return node;
  }

  function effortTable(used) {
    const table = el("table", "effort-table");
    table.setAttribute("aria-label", "The effort level each word comes to on your models");
    const head = el("tr");
    for (const text of ["Model", ...EFFORT_WORDS.map(([, label]) => label)]) {
      const cell = el("th", "", text);
      cell.scope = "col";
      head.append(cell);
    }

    const heads = el("thead");
    heads.append(head);
    const rows = el("tbody");
    for (const slot of used) rows.append(effortRow(slot));
    table.append(heads, rows);

    const card = el("div", "row-card effort-card");
    card.append(table);

    return card;
  }

  function effortRow({ name, model }) {
    const report = models.models[name];
    const option = report?.options?.find((each) => each.value === model);
    const text = `${name}, ${model === null ? "agent default" : (option?.name ?? model)}`;
    const who = el("th");
    who.scope = "row";
    who.title = text;
    const cell = el("span", "effort-model");
    const logo = agentLogoIcon(name);
    if (logo) cell.append(logo);
    cell.append(el("span", "effort-model-name", text));
    who.append(cell);

    const row = el("tr");
    row.append(who);
    const view = effortView(report, model);
    if (view?.levels.length) {
      for (const [word] of EFFORT_WORDS) row.append(el("td", "", view[word] ?? "model default"));

      return row;
    }

    // Not known: still asked, or the agent could not say.
    const unread = report?.status === "failed" || view === null;
    const why = unread ? "Could not be read" : `Asking ${name}…`;
    const none = el("td", "effort-unknown", view ? "Offers no effort setting" : why);
    none.colSpan = EFFORT_WORDS.length;
    if (report?.status === "failed") none.title = report.error;
    row.append(none);

    return row;
  }

  function laneRows() {
    const lanes = lanesOf(ui.view.settings);
    const gate = toggleSwitch(
      "hard-human-gate",
      lanes.hardHumanGate,
      () => save(setHardHumanGate(ui.view.settings, !lanes.hardHumanGate)),
      { label: "Ask me before building", disabled: locked() },
    );
    const triage = toggleSwitch(
      "auto-triage",
      lanes.autoTriage,
      () => save(setAutoTriage(ui.view.settings, !lanes.autoTriage)),
      { label: "Sort open issues", disabled: locked() },
    );
    const evalInterval = selectBox(
      "issue-eval-interval",
      "Issue re-evaluation interval",
      [
        ["1", "Every hour"],
        ["6", "Every 6 hours"],
        ["12", "Every 12 hours"],
        ["24", "Every 24 hours"],
        ["72", "Every 3 days"],
        ["168", "Every 7 days"],
      ],
      String(lanes.issueEvalIntervalHours ?? 24),
      (value) => save(setIssueEvalIntervalHours(ui.view.settings, Number(value) || 24)),
      { disabled: locked() || !lanes.autoTriage },
    );

    return [
      settingRow(
        "Ask me before building",
        "A Hard lane stops after its plans are judged, until you approve one",
        gate,
        { icon: "shieldCheck" },
      ),
      settingRow(
        "Sort open issues",
        "A read-only agent rates the open issues in the background, also with Autopilot off",
        triage,
        { icon: "layers" },
      ),
      settingRow(
        "Sort again",
        "Rates an issue again after this long, or sooner when new commits land",
        evalInterval,
        { icon: "refresh" },
      ),
    ];
  }

  // A text field of the settings, drawn with `value`, the text being typed or else the saved one:
  // `type` keeps what is typed, and `commit` saves it.
  function draftField(key, { label, placeholder, value, type, commit }) {
    const input = el("input", "field");
    input.type = "text";
    input.dataset.key = key;
    input.setAttribute("aria-label", label);
    input.value = value;
    input.placeholder = placeholder;
    input.disabled = locked();
    input.addEventListener("input", () => type(input.value));

    // Saved on leaving the field or on Enter, not on `change`: an input drawn again with the
    // draft (a model report, a poll) holds it as its value from the start, and `change` then
    // never fires for it. A redraw takes the input out of the page, which can blur it: that is
    // no leaving.
    input.addEventListener("blur", () => {
      if (input.isConnected) commit();
    });
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !isComposing(event)) commit();
    });

    return input;
  }

  // The command that checks each repository's work, one row each.
  function checkCommandRows() {
    const saved = autopilotOf(ui.view.settings).checkCommands;

    return checkedRepositories(ui.view).map((path) => {
      const name = path.split("/").findLast(Boolean) ?? path;
      const input = draftField(`check-command-${path}`, {
        label: `Check command of ${name}`,
        placeholder: "npm test",
        value: ui.checkDrafts[path] ?? saved[path] ?? "",
        type: (text) => {
          ui.checkDrafts[path] = text;
        },
        commit: () => {
          const { [path]: draft, ...others } = ui.checkDrafts;
          if (draft === undefined) return;

          const next = locked() ? null : setCheckCommands(ui.view.settings, { [path]: draft });
          ui.checkDrafts = others;
          if (next) save(next);
        },
      });

      input.classList.add("check-command");

      return settingRow(name, `Run in the work's own folder, for ${path}`, input, {
        icon: "shieldCheck",
      });
    });
  }

  function autopilotSection() {
    const ap = autopilotOf(ui.view.settings);
    const patch = (next) => save(updateAutopilot(ui.view.settings, next));

    const masterToggle = toggleSwitch(
      "autopilot-enabled",
      ap.enabled,
      () => patch({ enabled: !ap.enabled }),
      { label: "Autopilot", disabled: locked() },
    );

    const syncSelect = selectBox(
      "autopilot-sync-interval",
      "Background sync interval",
      [
        ["60", "Every 1 min"],
        ["120", "Every 2 min"],
        ["300", "Every 5 min"],
        ["600", "Every 10 min"],
        ["900", "Every 15 min"],
        ["1800", "Every 30 min"],
        ["3600", "Every hour"],
      ],
      String(ap.syncIntervalSecs),
      (value) => patch({ syncIntervalSecs: Number(value) || 600 }),
      { disabled: locked() },
    );

    const notifSelect = selectBox(
      "autopilot-notifications",
      "Desktop notifications",
      [
        ["off", "Off"],
        ["highSignal", "Urgent only"],
        ["all", "Everything"],
      ],
      ap.notifications,
      (value) => patch({ notifications: value }),
      { disabled: locked() },
    );

    const concSelect = selectBox(
      "autopilot-max-concurrent",
      "Max concurrent autopilot pipelines",
      [1, 2, 3, 4].map((n) => [String(n), String(n)]),
      String(ap.maxConcurrentPipelines),
      (value) => patch({ maxConcurrentPipelines: Number(value) || 2 }),
      { disabled: locked() },
    );

    const quotaSelect = selectBox(
      "autopilot-quota-threshold",
      "Quota pause threshold",
      [60, 70, 80, 90, 100].map((n) => [String(n), `${n}%`]),
      String(ap.quotaPauseThresholdPercent),
      (value) => patch({ quotaPauseThresholdPercent: Number(value) || 80 }),
      { disabled: locked() },
    );

    const dailySelect = selectBox(
      "autopilot-daily-limit",
      "Most launches in a day",
      [["", "No limit"], ...dailyLimits(ap.dailyLaunchLimit).map((n) => [String(n), String(n)])],
      String(ap.dailyLaunchLimit ?? ""),
      (value) => patch({ dailyLaunchLimit: Number(value) || null }),
      { disabled: locked() },
    );

    // The rules can be chosen while Autopilot is off, when they start nothing, so that what the
    // catch-up on turning it on takes up is the engineer's choice (`catch_up.rs`).
    const reviewToggle = toggleSwitch(
      "autopilot-review-prs",
      ap.autoReviewPrs,
      () => patch({ autoReviewPrs: !ap.autoReviewPrs }),
      { label: "Review pull requests", disabled: locked() },
    );
    const planToggle = toggleSwitch(
      "autopilot-plan-issues",
      ap.autoPlanHighPriorityIssues,
      () => patch({ autoPlanHighPriorityIssues: !ap.autoPlanHighPriorityIssues }),
      { label: "Plan urgent issues", disabled: locked() },
    );
    const fixCiToggle = toggleSwitch(
      "autopilot-fix-ci",
      ap.autoFixMyFailingCi,
      () => patch({ autoFixMyFailingCi: !ap.autoFixMyFailingCi }),
      { label: "Fix my failing checks", disabled: locked() },
    );

    const implLabelInput = draftField("autopilot-impl-label", {
      label: "Build issues labelled",
      placeholder: "postil:auto",
      value: ui.implLabelDraft ?? ap.autoImplementLabel ?? "",
      type: (text) => {
        ui.implLabelDraft = text;
      },
      commit: () => {
        const next = pendingImplLabelSave(ui.implLabelDraft, ui.view, locked());
        ui.implLabelDraft = null;
        if (next) save(next);
      },
    });

    const rows = checkCommandRows();

    return [
      settingSection(
        null,
        rowCard(
          settingRow(
            "Autopilot",
            ap.enabled
              ? "Starts work on its own when something happens on GitHub. It never merges."
              : "Off: the rules below start nothing. Turned on, it first takes up what is open under them.",
            masterToggle,
            { icon: "pilot" },
          ),
          settingRow(
            "Review pull requests",
            "Read-only: ready ones, and drafts Postil opened, before you mark them ready",
            reviewToggle,
            { icon: "eye" },
          ),
          settingRow(
            "Plan urgent issues",
            "Plans P0 and P1 issues you opened, then waits for your approval",
            planToggle,
            { icon: "note" },
          ),
          settingRow(
            "Fix my failing checks",
            "Writes code: a fix in its own worktree when CI fails on your pull request",
            fixCiToggle,
            { icon: "bolt" },
          ),
          settingRow(
            "Build issues labelled",
            "Writes code: builds Easy issues you opened that carry this label. Empty is off.",
            implLabelInput,
            { icon: "tag" },
          ),
        ),
      ),
      settingSection(
        "Limits",
        rowCard(
          settingRow(
            "Runs at once",
            "Across every project, and one for each project at most",
            concSelect,
            { icon: "play" },
          ),
          settingRow(
            "Pause when used",
            "Starts nothing more once an agent has used this much of its quota",
            quotaSelect,
            { icon: "activity" },
          ),
          settingRow(
            "Launches a day",
            "The most Autopilot starts in any 24 hours, over every project. The rest wait.",
            dailySelect,
            { icon: "clock" },
          ),
        ),
      ),
      settingSection(
        "Your check",
        ...(rows.length > 0 ? [rowCard(...rows)] : []),
        el(
          "p",
          "settings-hint",
          "Autopilot opens a pull request or pushes a fix only once this command passes on the " +
            "work, within 15 minutes. With none, it leaves both to you. There it runs in a sandbox, " +
            "and can write only to the work's own folder and temporary ones. It also runs once a " +
            "pipeline whose work is yours to go on from is done, on a copy, only to tell you the result.",
        ),
      ),
      settingSection(
        "Always on",
        rowCard(
          ...laneRows(),
          settingRow(
            "Check GitHub",
            "How often Postil reads the projects from GitHub",
            syncSelect,
            {
              icon: "clock",
            },
          ),
          settingRow("Notify me", "Notifications of macOS when a project changes", notifSelect, {
            icon: "bell",
          }),
        ),
      ),
    ];
  }

  // hippius-mem: where it stands, what to do next, the output of the last set up as it printed
  // it, and the switch. The switch shows once hippius-mem is ready, or while it is on, so a
  // removed hippius-mem can be let go.
  function teamMemory() {
    const memory = ui.view.memory;
    const state = memory.state;
    const on = ui.view.settings.agentMemory;
    const node = el("div", "settings-section");

    const shown = memoryState(memory, on);
    const backend = memoryBackendSummary(memory);
    const statusText =
      state?.kind === "ready" && backend.storage !== "unknown"
        ? `${shown.label} · ${backend.detail}`
        : shown.label;
    const said = el("span", "memory-state");
    said.append(el("span", "agent-usage", statusText), stateMark(shown));
    const row = settingRow(
      "hippius-mem",
      [shown.label, state?.path].filter(Boolean).join(": "),
      said,
      { icon: "database" },
    );
    row.classList.add("agent-row", shown.kind);
    const rows = [row];
    if (state?.kind === "ready" || on) {
      const flip = () => save(setAgentMemory(ui.view.settings, !on, state));
      const control = toggleSwitch("agent-memory", on, flip, {
        label: "Give agents team memory",
        disabled: locked() || (!on && state?.kind !== "ready"),
      });
      rows.push(
        settingRow(
          "Give agents team memory",
          "Agents recall the team's decisions and gotchas before they change code",
          control,
          { icon: "users" },
        ),
      );
    }

    node.append(rowCard(...rows));

    // doctor's own message, as it printed it, over several lines.
    if (state?.problem) node.append(el("pre", "memory-output failed", state.problem));
    if (state?.kind === "missing") {
      node.append(
        el(
          "p",
          "settings-hint",
          "Install hippius-mem (its install script, or cargo install) so that it is on PATH, " +
            "then Rescan.",
        ),
      );
    }

    if (canSetUp(state)) {
      node.append(
        el(
          "p",
          "settings-hint",
          "Set up writes hippius-mem's configuration and a vault in your home folder. It " +
            "changes no other tool.",
        ),
      );
    } else if (state?.kind === "unconfigured") {
      node.append(
        el(
          "p",
          "settings-hint",
          "hippius-mem doctor did not pass: fix what it says in a terminal " +
            "(hippius-mem doctor), then Check.",
        ),
      );
    }

    const setup = memory.setup;
    if (setup?.status === "succeeded" || setup?.status === "failed") {
      const failed = setup.status === "failed";
      node.append(
        el("pre", `memory-output${failed ? " failed" : ""}`, setup.output ?? setup.error),
      );
    }

    node.append(memoryActions(state, setup?.status === "running"));
    if (ui.memoryForm) node.append(memoryBackendForm(ui.memoryForm));

    return node;
  }

  // The buttons under hippius-mem's state: Rescan when it is missing, Check once it is found,
  // and Set up while it is not configured. None starts while a set up runs.
  function memoryActions(state, settingUp) {
    const actions = el("div", "settings-actions");
    if (settingUp) {
      actions.append(
        el("span", "settings-hint", "Setting up… the first set up downloads a 129 MB model."),
      );
    } else if (state === null) {
      actions.append(el("span", "settings-hint", "Checking hippius-mem…"));
    }

    if (state?.kind === "missing") {
      const rescan = controlButton("Rescan", "memory-rescan", rescanAgents);
      rescan.disabled = ui.scanning || settingUp;
      actions.append(rescan);

      return actions;
    }

    const check = controlButton("Check", "memory-check", () => memoryJob("api/memory/check"));
    check.disabled = state === null || settingUp;
    actions.append(check);
    if (canSetUp(state)) {
      const setUp = controlButton("Set up", "memory-setup", () =>
        memoryJob("api/memory/setup", { setUp: true }),
      );
      setUp.disabled = settingUp;
      actions.append(setUp);
    }

    if (state && state.kind !== "missing") {
      const s3 = controlButton("Move to S3…", "memory-s3", () => {
        ui.memoryForm = {
          kind: "s3",
          bucket: "",
          accessKeyId: "",
          secretAccessKey: "",
          endpoint: "",
          team: "",
        };
        render();
      });
      s3.disabled = settingUp;
      const join = controlButton("Join a team…", "memory-join", () => {
        ui.memoryForm = { kind: "join", bundle: "" };
        render();
      });
      join.disabled = settingUp;
      actions.append(s3, join);
    }

    return actions;
  }

  function memoryBackendForm(form) {
    const node = el("form", "agent-form");
    node.addEventListener("keydown", (event) => {
      // Escape cancelling an input method's candidate is not Escape closing the form.
      if (event.key !== "Escape" || isComposing(event)) return;

      event.preventDefault();
      event.stopPropagation();

      // Not while it is sent: its failure would then have no form to be shown in.
      if (form.submitting) return;

      ui.memoryForm = null;
      render();
    });
    const makeField = (label, key, value, placeholder, type = "text") => {
      const wrap = el("label", "agent-field");
      const input = el("input", "field");
      input.type = type;
      input.value = value;
      input.placeholder = placeholder;
      input.dataset.key = `memory-${key}`;
      input.autocomplete = "off";
      input.spellcheck = false;
      input.disabled = Boolean(form.submitting);
      input.addEventListener("input", () => {
        form[key] = input.value;
      });
      wrap.append(el("span", "settings-hint", label), input);

      return wrap;
    };
    if (form.kind === "s3") {
      node.append(
        el(
          "p",
          "settings-hint",
          "Runs `hippius-mem upgrade` to copy your local vault to a paid Hippius / S3 bucket. " +
            "Your secret key is passed via stdin and never stored by Postil.",
        ),
        makeField("Bucket", "bucket", form.bucket, "my-team-vault"),
        makeField("Access key ID", "accessKeyId", form.accessKeyId, "AKIA…"),
        makeField(
          "Secret access key",
          "secretAccessKey",
          form.secretAccessKey,
          "••••••••",
          "password",
        ),
        makeField("Endpoint (optional)", "endpoint", form.endpoint, "https://s3.hippius.com"),
        makeField("Team name (optional)", "team", form.team, "core"),
      );
    } else {
      const wrap = el("label", "agent-field");
      const area = el("textarea", "field");
      area.rows = 3;
      area.value = form.bundle;
      area.dataset.key = "memory-join-bundle";
      area.placeholder = "Paste founder's hippius-mem invite bundle…";
      area.disabled = Boolean(form.submitting);
      area.addEventListener("input", () => {
        form.bundle = area.value;
      });
      wrap.append(
        el("span", "settings-hint", "Invite bundle (`hippius-mem join --bundle -`)"),
        area,
      );
      node.append(wrap);
    }

    if (form.error) {
      node.append(el("div", "form-error", form.error));
    }

    const actions = el("div", "settings-actions");
    const submit = el(
      "button",
      "button primary",
      form.submitting ? "Working…" : form.kind === "s3" ? "Move" : "Join",
    );
    submit.type = "submit";
    // A key, as the custom agent form's has: the redraw that follows a click on it finds no
    // enabled control beside it while the form is sent, and gives the dialog the focus.
    submit.dataset.key = "memory-form-submit";
    submit.disabled = Boolean(form.submitting);
    const cancel = controlButton("Cancel", "memory-form-cancel", () => {
      ui.memoryForm = null;
      render();
    });
    cancel.disabled = Boolean(form.submitting);
    actions.append(cancel, submit);
    node.append(actions);
    node.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (form.submitting) return;

      const route = form.kind === "s3" ? "api/memory/upgrade" : "api/memory/join";
      const payload =
        form.kind === "s3"
          ? {
              bucket: form.bucket.trim(),
              accessKeyId: form.accessKeyId.trim(),
              secretAccessKey: form.secretAccessKey,
              endpoint: form.endpoint.trim() || null,
              team: form.team.trim() || null,
            }
          : { bundle: form.bundle };
      form.submitting = true;
      form.error = null;
      render();
      try {
        const sent = ui.saves;
        const view = await fetchSettingsJson(route, {
          method: "POST",
          body: JSON.stringify(payload),
        });
        ui.memoryForm = null;
        ui.settingUp = true;
        show(view, sent);
      } catch (error) {
        form.submitting = false;
        // The dialog closed meanwhile, its form with it: the failure is said all the same.
        if (ui.memoryForm !== form) {
          fail(error);

          return;
        }

        form.error = String(error.message ?? error);
        render();
      }
    });

    return node;
  }

  // Starts a check or a set up of hippius-mem; the reply says it runs, and `show` asks again
  // until it ends. A set up is marked as this dialog's only once its reply is in: the process
  // answers in order, so every reply after it knows of the set up, and an older poll's reply
  // with an earlier set up's end cannot end this one.
  async function memoryJob(route, { setUp = false } = {}) {
    try {
      const sent = ui.saves;
      const view = await fetchSettingsJson(route, { method: "POST" });
      if (setUp) ui.settingUp = true;
      show(view, sent);
    } catch (error) {
      fail(error);
    }
  }

  function footer() {
    const node = el("footer", "settings-footer");
    const file = el("span", "settings-file");
    if (ui.view?.file) {
      file.append(uiIcon("file"));
      file.title = ui.view.file;
      file.setAttribute("role", "img");
      file.setAttribute("aria-label", `Settings file: ${ui.view.file}`);
    }

    const said = ui.error ?? (ui.saved ? "Saved" : "");
    const status = el("span", `settings-status${ui.error ? " failed" : ""}`, said);
    status.setAttribute("role", "status");
    node.append(file, status);
    if (ui.section === "agents" && ui.view?.agents) {
      node.append(rescanButton("rescan", rescanAgents, { scanning: ui.scanning }));
    }

    node.append(controlButton("Done", "done", () => dialogEl.close(), "button primary"));

    return node;
  }

  dialogEl.addEventListener("close", () => {
    // A check or set up of hippius-mem is followed to its end with the dialog closed too
    // (`show`): the page shows its state, and a set up started here turns team memory on.
    if (!ui.view?.memory.pending) clearTimeout(ui.pollTimer);
    // One save for both, as each holds the whole settings.
    const checks = ui.view && !locked() ? setCheckCommands(ui.view.settings, ui.checkDrafts) : null;
    const settings = checks?.settings ?? ui.view?.settings;
    const pending = pendingImplLabelSave(ui.implLabelDraft, { settings }, locked()) ?? checks;
    ui.implLabelDraft = null;
    ui.checkDrafts = {};
    if (pending) void save(pending);
    models.reset();
    ui.form = null;
    ui.memoryForm = null;
    ui.confirmReset = false;
  });
  // A click on the backdrop lands on the dialog element itself, outside its panel.
  dialogEl.addEventListener("mousedown", (event) => {
    if (event.target === dialogEl) dialogEl.close();
  });

  return {
    // Reads the settings, applies them without opening the dialog, and returns the view.
    async load() {
      return refresh();
    },
    view() {
      return ui.view;
    },
    // Updates the cached view when another flow (the startup wizard) saved settings.
    sync(view) {
      show(view);
    },
    // Toggles Autopilot enabled state from the Hub header via the serialized save queue.
    async setAutopilotEnabled(enabled) {
      if (!ui.view) await refresh();
      if (!ui.view || ui.view.problem) return false;
      return save(updateAutopilot(ui.view.settings, { enabled: Boolean(enabled) }));
    },
    async open(section = null) {
      if (dialogEl.open) {
        if (section) goToSection(section);

        return;
      }

      ui.error = null;
      ui.saved = false;
      if (section) ui.section = section;
      render();
      dialogEl.showModal();
      // `showModal` focuses the first control, the close button, which then shows a focus
      // ring no one asked for. The dialog itself takes the focus instead; Tab still reaches
      // every control, and Escape still closes it.
      dialogEl.focus();
      await refresh().catch(fail);
    },
    close() {
      if (dialogEl.open) dialogEl.close();
    },
  };
}
