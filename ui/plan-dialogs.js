// Modal dialog for creating a new Planning Mode session (`ui/plan-view.js`).

import { dialogHeader } from "./dialog-parts.js";
import { el, isComposing, postilCheckbox, uiIcon } from "./dom.js";
import { parseIssueLabels } from "./hub.js";
import { PLAN_QUICK_ACTIONS } from "./plan-helpers.js";

export function openCreatePlanModal({
  dialog,
  repos,
  initialRepo,
  title = "",
  goal = "",
  labels = [],
  fetchJson,
  onCreated,
}) {
  if (!dialog || repos.length === 0) return;

  let submitting = false;
  const close = () => {
    if (!submitting && dialog.open) dialog.close();
  };

  const header = dialogHeader({
    title: "New Planning Session",
    titleId: "plan-create-dialog-title",
    where: "",
    onClose: close,
  });

  const form = el("form", "hub-issue-form");
  form.noValidate = true;

  const repoWrap = el("label", "hub-issue-field");
  const repoSelect = el("select", "select hub-issue-select");
  for (const repo of repos) {
    const opt = el("option", "", repo.branch ? `${repo.name} (${repo.branch})` : repo.name);
    opt.value = repo.path;
    if (repo.path === initialRepo) opt.selected = true;
    repoSelect.append(opt);
  }
  repoWrap.append(el("span", "hub-issue-label", "Repository"), repoSelect);

  const titleWrap = el("label", "hub-issue-field");
  const titleInput = el("input", "field hub-issue-input");
  titleInput.type = "text";
  titleInput.autocomplete = "off";
  titleInput.placeholder = "Short summary of what you want to plan…";
  titleInput.value = title;
  titleWrap.append(el("span", "hub-issue-label", "Plan Title"), titleInput);

  const goalWrap = el("label", "hub-issue-field");
  const goalInput = el("textarea", "field hub-issue-textarea");
  goalInput.rows = 6;
  goalInput.placeholder =
    "Describe what you want to build, constraints, or questions for the Planner (Markdown supported)…";
  goalInput.value = goal;
  goalWrap.append(el("span", "hub-issue-label", "Goal & Constraints"), goalInput);

  const labelsWrap = el("label", "hub-issue-field");
  const labelsInput = el("input", "field hub-issue-input");
  labelsInput.type = "text";
  labelsInput.autocomplete = "off";
  labelsInput.placeholder = "enhancement, architecture (optional, comma-separated)";
  labelsInput.value = labels.join(", ");
  labelsWrap.append(el("span", "hub-issue-label", "Labels"), labelsInput);

  const autoStartRow = el("label", "plan-auto-start-row");
  let autoStart = true;
  const autoCb = postilCheckbox({
    checked: true,
    ariaLabel: "Start Planner immediately",
    onChange: (checked) => {
      autoStart = checked;
    },
  });
  autoStartRow.append(
    autoCb,
    el("span", "", "Start read-only Planner immediately to explore repo & draft plan"),
  );

  const errorEl = el("div", "hub-issue-error");
  errorEl.setAttribute("role", "alert");
  errorEl.hidden = true;

  const footer = el("footer", "hub-issue-foot");
  const hint = el("span", "hub-issue-shortcut", "⌘↵ to create");
  const actions = el("div", "hub-issue-actions");
  const cancelBtn = el("button", "button", "Cancel");
  cancelBtn.type = "button";
  cancelBtn.addEventListener("click", close);
  const submitBtn = el("button", "button primary hub-icon-btn");
  submitBtn.type = "submit";
  const submitLabel = el("span", "", "Create Plan");
  submitBtn.append(uiIcon("plus"), submitLabel);
  actions.append(cancelBtn, submitBtn);
  footer.append(hint, actions);

  const setBusy = (busy) => {
    submitting = busy;
    repoSelect.disabled = busy;
    titleInput.disabled = busy;
    goalInput.disabled = busy;
    labelsInput.disabled = busy;
    autoCb.disabled = busy;
    cancelBtn.disabled = busy;
    submitBtn.disabled = busy;
    submitLabel.textContent = busy ? "Creating…" : "Create Plan";
  };

  const submit = async () => {
    if (submitting) return;
    const chosenPath = repoSelect.value;
    const chosenRepo = repos.find((r) => r.path === chosenPath);
    const planTitle = titleInput.value.trim();
    const planGoal = goalInput.value.trim();
    if (!planTitle) {
      errorEl.textContent = "Please enter a plan title.";
      errorEl.hidden = false;
      titleInput.focus();
      return;
    }
    errorEl.hidden = true;
    setBusy(true);
    try {
      const created = await fetchJson("api/plans", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          repoPath: chosenPath,
          repoName: chosenRepo?.name ?? "",
          title: planTitle,
          goal: planGoal,
          labels: parseIssueLabels(labelsInput.value),
        }),
      });
      submitting = false;
      dialog.close();
      const initialPrompt = autoStart
        ? planGoal
          ? `${planGoal}\n\n${PLAN_QUICK_ACTIONS[0].prompt}`
          : PLAN_QUICK_ACTIONS[0].prompt
        : null;
      onCreated(created, initialPrompt);
    } catch (error) {
      errorEl.textContent = String(error?.message ?? error);
      errorEl.hidden = false;
      setBusy(false);
    }
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void submit();
  });
  form.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
      event.preventDefault();
      void submit();
    }
  });

  if (dialog.open) return;
  form.append(repoWrap, titleWrap, goalWrap, labelsWrap, autoStartRow, errorEl, footer);
  dialog.replaceChildren(header, form);
  // Close on press, not click, so selecting text inside the form and releasing on the
  // backdrop never discards the user's draft.
  dialog.onmousedown = (event) => {
    if (event.target === dialog) close();
  };
  dialog.oncancel = (event) => {
    if (submitting) event.preventDefault();
  };
  if (!dialog.open) dialog.showModal();
  titleInput.focus();
}
