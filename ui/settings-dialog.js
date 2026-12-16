// The settings dialog: draws `api/settings` and saves every change as it is made, so there is
// no Save button and nothing to lose by closing. The rules for each change are in
// settings.js; the Rust process checks them again and owns the file (src/settings.rs).
//
// The dialog is redrawn whole after every change: it has a few dozen controls, so a redraw
// costs nothing noticeable, and one drawing function is easier to keep right than updates by
// hand. The control that had the focus gets it back by its `data-key`.

import { asCloseButton, composingGate, el, isComposing, showToast, uiIcon } from "./dom.js";
import { memoryBackendSummary } from "./hub.js";
import {
  SCAN_POLL_MS,
  THEMES,
  agentActionsRow,
  agentListRow,
  agentSlotControl,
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
  reviewerControls,
  segmented,
  selectBox,
  settingRow,
  settingSection,
  slotAddRow,
  slotAgentName,
  stateMark,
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
    // The section the list beside the body marks: the one scrolled to.
    section: "appearance",
    // A section the list was clicked to: marked until the engineer scrolls, as the body may
    // stop short of bringing it to the top, at its end.
    chosen: false,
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
    if (dialogEl.open && !view.problem) models.request(ui.view.settings);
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
    if (!dialogEl.open) showToast(message);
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
      models.request(next.settings);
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

  const change = (update) => () => save(update(ui.view.settings));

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
    // A section chosen in the list is where the body is, or is scrolling to, and replacing
    // the body ended that scroll: the new one is put at the section, not where the old was.
    const chosen = ui.chosen && body.querySelector(`[data-section="${ui.section}"]`);
    body.scrollTop = chosen ? chosen.offsetTop - body.offsetTop : scrolled;
    // A scroll the body before this one had not yet been followed for is followed here: its
    // own frame finds that body gone, and setting the same position again is no scroll.
    // Not while the dialog is closed: nothing is laid out then, and nothing can be measured.
    if (body.clientHeight > 0) followScroll(body, dialogEl.querySelector(".settings-nav"));
    restoreDialogFocus(dialogEl, focus.key, focus.selection);
  }

  function panel() {
    const node = el("div", "settings-panel");
    const header = el("header", "settings-header");
    const title = el("h2", "settings-title", "Settings");
    title.id = "settings-title";
    const close = asCloseButton(controlButton("", "close", () => dialogEl.close(), "icon-button"));
    header.append(title, close);

    const body = el("div", "settings-body");
    const nav = el("nav", "settings-nav");
    nav.setAttribute("aria-label", "Settings sections");
    if (!ui.view) body.append(el("p", "settings-hint", "Loading…"));
    else {
      if (ui.view.problem) body.append(problem());
      for (const [key, label, hint, draw] of SECTIONS) {
        const section = draw();
        section.dataset.section = key;
        // A section whose own hint leads it keeps that one, said once.
        const heading = section.querySelector(".settings-heading");
        if (!heading?.nextElementSibling?.classList.contains("settings-hint")) {
          heading?.after(el("p", "settings-lede", hint));
        }
        body.append(section);
        const link = controlButton(
          label,
          `section-${key}`,
          () => goToSection(key),
          "settings-nav-btn",
        );
        if (ui.section === key) link.setAttribute("aria-current", "true");
        nav.append(link);
      }
    }
    let scrollRaf = 0;
    body.addEventListener(
      "scroll",
      () => {
        if (scrollRaf) return;
        scrollRaf = requestAnimationFrame(() => {
          scrollRaf = 0;
          // Drawn again since the scroll: the new body was followed as it was drawn, and
          // this one, out of the page, measures as if every section were at its top.
          if (body.isConnected) followScroll(body, nav);
        });
      },
      { passive: true },
    );
    const scrolledByHand = () => (ui.chosen = false);
    for (const kind of ["wheel", "touchmove", "keydown", "pointerdown"]) {
      body.addEventListener(kind, scrolledByHand, { passive: true });
    }
    const columns = el("div", "settings-columns");
    columns.append(nav, body);
    node.append(header, columns, footer());
    return node;
  }

  // The sections, in order, as the list beside them names them (the Dusk board).
  const SECTIONS = [
    ["appearance", "Appearance", "How the window and the code look.", appearance],
    ["startup", "Startup", "What Postil shows when it opens.", startup],
    ["agents", "Agents", "Coding agents Postil can start over ACP.", agents],
    ["tiers", "Model tiers", "Lanes pick models for each stage from these.", capabilityTiers],
    ["lanes", "Lanes & Hub", "How pipelines run.", executionLanes],
    ["autopilot", "Autopilot", "What Postil does without being asked.", autopilotSection],
    ["memory", "Team memory", "hippius-mem: notes the team's agents share.", teamMemory],
  ];

  // Scrolls the body to a section, its heading at the top.
  function goToSection(key) {
    const body = dialogEl.querySelector(".settings-body");
    const section = body?.querySelector(`[data-section="${key}"]`);
    if (!section) return;
    ui.section = key;
    ui.chosen = true;
    body.scrollTo({ top: section.offsetTop - body.offsetTop, behavior: "smooth" });
    markSection(dialogEl.querySelector(".settings-nav"), key);
  }

  // The list marks the section at the top of the body as it scrolls.
  function followScroll(body, nav) {
    if (ui.chosen) return;
    const top = body.scrollTop + body.offsetTop + 24;
    let current = SECTIONS[0][0];
    for (const section of body.querySelectorAll("[data-section]")) {
      if (section.offsetTop <= top) current = section.dataset.section;
    }
    // Scrolled to the end, the last section is the one read, however short it is.
    if (body.scrollTop + body.clientHeight >= body.scrollHeight - 2) {
      current = SECTIONS[SECTIONS.length - 1][0];
    }
    if (current === ui.section) return;
    ui.section = current;
    markSection(nav, current);
  }

  function markSection(nav, key) {
    for (const link of nav?.children ?? []) {
      if (link.dataset.key === `section-${key}`) link.setAttribute("aria-current", "true");
      else link.removeAttribute("aria-current");
    }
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
    const settings = ui.view.settings;
    const size = settings.codeFontSize;
    const stepper = fontStepper(
      size,
      ui.view.fontSizes,
      (step) => change((s) => ({ settings: { ...s, codeFontSize: size + step } }))(),
      { disabled: locked() },
    );
    const tabs = ui.view.tabWidths.map((width) => [width, String(width)]);
    return settingSection(
      "Appearance",
      settingRow(
        "Theme",
        null,
        segmented(
          "theme",
          THEMES,
          settings.theme,
          (theme) => change((s) => ({ settings: { ...s, theme } }))(),
          { disabled: locked() },
        ),
      ),
      settingRow("Code font size", null, stepper),
      settingRow(
        "Tab width",
        "Columns per tab character",
        segmented(
          "tab",
          tabs,
          settings.tabWidth,
          (tabWidth) => change((s) => ({ settings: { ...s, tabWidth } }))(),
          { disabled: locked() },
        ),
      ),
    );
  }

  function startup() {
    const on = ui.view.settings.reopenLastProject;
    const flip = change((s) => ({ settings: { ...s, reopenLastProject: !on } }));
    const control = toggleSwitch("reopen", on, flip, {
      label: "Reopen the last project",
      disabled: locked(),
    });
    const rows = [
      settingRow(
        "Reopen the last project",
        "Instead of the welcome screen, when Postil starts without a folder",
        control,
      ),
    ];
    if (openWizard) {
      const launch = controlButton("Run Setup Wizard…", "run-wizard", () => {
        dialogEl.close();
        openWizard();
      });
      launch.disabled = locked();
      rows.push(
        settingRow("Setup wizard", "Walk through agents, appearance and startup settings", launch),
      );
    }
    return settingSection("Startup", ...rows);
  }

  function agents() {
    const node = settingSection(
      "Agents",
      el(
        "p",
        "settings-hint",
        "Turn on the agents Postil may use. Notes go to one agent; reviewers then check its " +
          "work, one after another.",
      ),
    );
    // Only before the first scan finished is there no list to show.
    if (ui.view.agents === null) {
      node.append(el("p", "settings-hint scanning", "Looking for installed agents…"));
      return node;
    }
    const list = el("div", "agent-list");
    for (const agent of agentRows(ui.view.agents, ui.view.settings)) {
      list.append(
        agentListRow(agent, {
          disabled: locked(),
          formOpen: ui.form !== null,
          onToggle: (checked) => save(setEnabled(ui.view.settings, agent.name, checked)),
          onEdit: () =>
            openForm({ previous: agent.name, name: agent.name, command: agent.command }),
          onRemove: () => save(removeCustomAgent(ui.view.settings, agent.name)),
        }),
      );
    }
    list.append(
      agentActionsRow({
        addKey: "agent-add",
        onAdd: () => openForm({ previous: null, name: "", command: "" }),
        addDisabled: locked() || ui.form !== null,
        rescanKey: "rescan",
        onRescan: rescanAgents,
        scanning: ui.scanning,
      }),
    );
    node.append(list);
    if (ui.form) {
      node.append(
        customAgentForm(ui.form, {
          onSubmit: submitAgentForm,
          onCancel: () => {
            ui.form = null;
            render();
          },
        }),
      );
    }
    node.append(chosenAgent(), analyzer(), reviewers());
    return node;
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

  function chosenAgent() {
    const control = agentSlotControl("agent", ui.view.settings, models.models, {
      disabled: locked(),
      onAgent: (name) => save(setAgent(ui.view.settings, name)),
      onModel: (model) => save(setAgentModel(ui.view.settings, model)),
    });
    const node = settingRow(
      "Send notes to",
      "The agent that works on the notes, and its model",
      control,
    );
    node.classList.add("stacked");
    return node;
  }

  function analyzer() {
    const control = agentSlotControl("analyzer", ui.view.settings, models.models, {
      slot: ui.view.settings.analyzer,
      label: "Analyzer",
      emptyLabel: "Same as Send notes to",
      disabled: locked(),
      onAgent: (name) => save(setAnalyzer(ui.view.settings, name)),
      onModel: (model) => save(setAnalyzerModel(ui.view.settings, model)),
    });
    const node = settingRow(
      "Analyzer",
      "The agent that draws the map of the repository, read-only, and its model",
      control,
    );
    node.classList.add("stacked");
    return node;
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
    const node = settingRow(
      "Reviewers",
      "Each one reviews the agent's work, in this order",
      control,
    );
    node.classList.add("stacked");
    return node;
  }

  function capabilityTiers() {
    const settings = ui.view.settings;
    const tiers = tiersOf(settings);
    const node = settingSection(
      "Model capability tiers",
      el(
        "p",
        "settings-hint",
        "Group your enabled (Agent, Model) pairs into Fast, Standard, and Frontier tiers. " +
          "Add two Frontier models so Hard Lane plans and judges across independent models.",
      ),
    );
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
          { disabled: locked() },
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
      const row = settingRow(label, hint, card);
      row.classList.add("stacked");
      node.append(row);
    }
    return node;
  }

  function executionLanes() {
    const lanes = lanesOf(ui.view.settings);
    const gate = toggleSwitch(
      "hard-human-gate",
      lanes.hardHumanGate,
      () => save(setHardHumanGate(ui.view.settings, !lanes.hardHumanGate)),
      { label: "Pause Hard Lane after Plan Judge", disabled: locked() },
    );
    const triage = toggleSwitch(
      "auto-triage",
      lanes.autoTriage,
      () => save(setAutoTriage(ui.view.settings, !lanes.autoTriage)),
      { label: "Auto-triage Hub queue", disabled: locked() },
    );
    const evalInterval = selectBox(
      "issue-eval-interval",
      "Issue re-evaluation interval",
      [
        ["1", "Every 1 hour"],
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
    return settingSection(
      "Execution lanes & Hub",
      el(
        "p",
        "settings-hint",
        "Easy: 1 agent, no review · Middle: 1 agent + independent review · Hard: 2 Frontier " +
          "models plan & judge + implementation + 2 independent reviews + final judge.",
      ),
      settingRow(
        "Pause Hard Lane at Plan Gate",
        "Let you approve or toggle Plan Judge proposals before implementation begins",
        gate,
      ),
      settingRow(
        "Automatic Hub priority triage",
        "Continuously evaluate open issues in the background with a read-only agent (runs even with Autopilot off)",
        triage,
      ),
      settingRow(
        "Issue re-evaluation interval",
        "Refresh an open issue's AI evaluation after this time (or sooner if new commits land)",
        evalInterval,
      ),
    );
  }

  function autopilotSection() {
    const ap = autopilotOf(ui.view.settings);
    const patch = (next) => save(updateAutopilot(ui.view.settings, next));

    const masterToggle = toggleSwitch(
      "autopilot-enabled",
      ap.enabled,
      () => patch({ enabled: !ap.enabled }),
      { label: "Enable Autopilot rules", disabled: locked() },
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
        ["3600", "Every 60 min"],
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
        ["highSignal", "High signal (P0/P1, CI fail)"],
        ["all", "All Hub events"],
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

    const reviewToggle = toggleSwitch(
      "autopilot-review-prs",
      ap.autoReviewPrs,
      () => patch({ autoReviewPrs: !ap.autoReviewPrs }),
      { label: "Auto-review ready PRs", disabled: locked() || !ap.enabled },
    );
    const planToggle = toggleSwitch(
      "autopilot-plan-issues",
      ap.autoPlanHighPriorityIssues,
      () => patch({ autoPlanHighPriorityIssues: !ap.autoPlanHighPriorityIssues }),
      { label: "Auto-plan P0/P1 issues", disabled: locked() || !ap.enabled },
    );
    const fixCiToggle = toggleSwitch(
      "autopilot-fix-ci",
      ap.autoFixMyFailingCi,
      () => patch({ autoFixMyFailingCi: !ap.autoFixMyFailingCi }),
      { label: "Auto-fix failing CI on my PRs", disabled: locked() || !ap.enabled },
    );

    const implLabelInput = el("input", "field");
    implLabelInput.type = "text";
    implLabelInput.dataset.key = "autopilot-impl-label";
    implLabelInput.value = ui.implLabelDraft ?? ap.autoImplementLabel ?? "";
    implLabelInput.placeholder = "e.g. postil:auto (empty = off)";
    implLabelInput.disabled = locked() || !ap.enabled;
    implLabelInput.addEventListener("input", () => {
      ui.implLabelDraft = implLabelInput.value;
    });
    // Saved on leaving the field or on Enter, not on `change`: an input drawn again with the
    // draft (a model report, a poll) holds it as its value from the start, and `change` then
    // never fires for it.
    const commitLabel = () => {
      if (ui.implLabelDraft === null) return;
      const trimmed = ui.implLabelDraft.trim();
      ui.implLabelDraft = null;
      if (trimmed !== (ap.autoImplementLabel ?? "")) patch({ autoImplementLabel: trimmed || null });
    };
    // A redraw takes the input out of the page, which can blur it: that is no leaving.
    implLabelInput.addEventListener("blur", () => {
      if (implLabelInput.isConnected) commitLabel();
    });
    implLabelInput.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !isComposing(event)) commitLabel();
    });

    return settingSection(
      "Proactive Hub & Autopilot",
      el(
        "p",
        "settings-hint",
        "Background sync runs continuously in Rust across monitored repos. Enable Autopilot rules " +
          "to automatically prepare reviews, plans, or guarded fixes with concurrency and quota limits. " +
          "Autopilot never merges PRs or branches — everything stays open for you to review and merge.",
      ),
      settingRow(
        "Background sync interval",
        "How often Postil polls GitHub in the background",
        syncSelect,
      ),
      settingRow("Desktop notifications", "Native alerts when monitored repos change", notifSelect),
      settingRow(
        "Enable Autopilot",
        "Allow automatic pipeline launches from Hub events",
        masterToggle,
      ),
      settingRow(
        "Max concurrent pipelines",
        "Global cap across all repos (max 1 per repo)",
        concSelect,
      ),
      settingRow(
        "Quota pause threshold",
        "Defer autopilot launches when provider quota reaches this %",
        quotaSelect,
      ),
      settingRow(
        "Auto-review ready PRs (read-only)",
        "Run PR review when a non-draft PR opens or receives new commits",
        reviewToggle,
      ),
      settingRow(
        "Auto-plan P0/P1 issues (Plan Gate)",
        "Run Hard-lane planning and pause at the Human Plan Gate for approval",
        planToggle,
      ),
      settingRow(
        "Auto-fix failing CI on my PRs (write)",
        "Launch a fix pipeline in a worktree when CI fails on your PR",
        fixCiToggle,
      ),
      settingRow(
        "Auto-implement Easy issues with label (write)",
        "Automatically implement Easy-lane issues carrying this label",
        implLabelInput,
      ),
    );
  }

  // hippius-mem: where it stands, what to do next, the output of the last set up as it printed
  // it, and the switch. The switch shows once hippius-mem is ready, or while it is on, so a
  // removed hippius-mem can be let go.
  function teamMemory() {
    const memory = ui.view.memory;
    const state = memory.state;
    const on = ui.view.settings.agentMemory;
    const node = settingSection(
      "Team memory",
      el(
        "p",
        "settings-hint",
        "hippius-mem keeps the team's decisions and gotchas, for agents to recall before they " +
          "change code.",
      ),
    );

    const shown = memoryState(memory, on);
    const backend = memoryBackendSummary(memory);
    const row = el("div", `agent-row ${shown.kind}`);
    const text = el("div", "agent-text");
    const statusText =
      state?.kind === "ready" && backend.storage !== "unknown"
        ? `${shown.label} · ${backend.detail}`
        : shown.label;
    text.append(el("span", "agent-name", "hippius-mem"), el("span", "agent-usage", statusText));
    if (state?.path) {
      text.append(el("span", "agent-command", state.path));
      row.title = `${shown.label}: ${state.path}`;
    }
    row.append(stateMark(shown), text);
    const card = el("div", "agent-list");
    card.append(row);
    node.append(card);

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
          "Set up runs hippius-mem quickstart --no-wire: it writes hippius-mem's configuration " +
            "and a local trial vault in your home folder, and prints where. It changes no " +
            "other tool's settings.",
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
    if (state?.kind === "ready" || on) {
      const flip = () => save(setAgentMemory(ui.view.settings, !on, state));
      const control = toggleSwitch("agent-memory", on, flip, {
        label: "Give agents team memory",
        disabled: locked() || (!on && state?.kind !== "ready"),
      });
      node.append(
        settingRow("Give agents team memory", "hippius-mem joins every agent's session", control),
      );
    }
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
      const setUp = controlButton("Set up local trial vault", "memory-setup", () =>
        memoryJob("api/memory/setup", { setUp: true }),
      );
      setUp.disabled = settingUp;
      actions.append(setUp);
    }
    if (state && state.kind !== "missing") {
      const s3 = controlButton("Upgrade to Remote S3…", "memory-s3", () => {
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
      const join = controlButton("Join Team Vault…", "memory-join", () => {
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
      form.submitting ? "Working…" : form.kind === "s3" ? "Upgrade to S3" : "Join Vault",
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
    // The path is laid out right to left so that a cut keeps its end, the file name; the
    // marks keep its own characters left to right, or the leading `/` would move to the end.
    const path = ui.view?.file ? `\u200E${ui.view.file}\u200E` : "";
    const file = el("span", "settings-file", path);
    file.title = ui.view?.file ?? "";
    const said = ui.error ?? (ui.saved ? "Saved" : "");
    const status = el("span", `settings-status${ui.error ? " failed" : ""}`, said);
    status.setAttribute("role", "status");
    node.append(file, status);
    return node;
  }

  dialogEl.addEventListener("close", () => {
    // A check or set up of hippius-mem is followed to its end with the dialog closed too
    // (`show`): the page shows its state, and a set up started here turns team memory on.
    if (!ui.view?.memory.pending) clearTimeout(ui.pollTimer);
    const pending = pendingImplLabelSave(ui.implLabelDraft, ui.view, locked());
    ui.implLabelDraft = null;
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
      if (section) {
        ui.section = section;
        ui.chosen = true;
      }
      render();
      dialogEl.showModal();
      // `showModal` focuses the first control, the close button, which then shows a focus
      // ring no one asked for. The dialog itself takes the focus instead; Tab still reaches
      // every control, and Escape still closes it.
      dialogEl.focus();
      if (section) goToSection(section);
      await refresh().catch(fail);
      if (section && dialogEl.open) goToSection(section);
    },
    close() {
      if (dialogEl.open) dialogEl.close();
    },
  };
}
