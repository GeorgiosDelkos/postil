// The team memory page of the settings dialog: where hippius-mem stands, its set up, and the forms
// that move it to S3 or join a team.

import { el, isComposing } from "./dom.js";
import { memoryBackendSummary } from "./hub.js";
import {
  controlButton,
  rowCard,
  settingRow,
  stateMark,
  toggleSwitch,
} from "./settings-controls.js";
import { fetchSettingsJson } from "./settings-requests.js";
import { canSetUp, memoryState, setAgentMemory } from "./settings.js";

// The team memory page. `ui` is the dialog's state, `save(next)` saves a change, `locked()` says
// whether the file refuses any, `render()` draws the dialog again, `show(view, sent)` takes a reply
// of api/settings, `fail(error)` says what went wrong, and `rescanAgents()` looks for hippius-mem
// again. Returns what draws the page.
export function memorySettings({ ui, save, locked, render, show, fail, rescanAgents }) {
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

  return teamMemory;
}
