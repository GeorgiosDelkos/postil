// The Autopilot page of the settings dialog: its rules and limits, the command that checks each
// repository's work, and what runs in the background with Autopilot off too.

import { el, isComposing } from "./dom.js";
import {
  rowCard,
  selectBox,
  settingRow,
  settingSection,
  toggleSwitch,
} from "./settings-controls.js";
import {
  lanesOf,
  autopilotOf,
  setAutoTriage,
  setIssueEvalIntervalHours,
  updateAutopilot,
  dailyLimits,
  checkedRepositories,
  setCheckCommands,
  setHardHumanGate,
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

// The Autopilot page. `ui` is the dialog's state, `save(next)` saves a change and `locked()` says
// whether the file refuses any. Returns what draws the page's parts.
export function autopilotSettings({ ui, save, locked }) {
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

  return autopilotSection;
}
