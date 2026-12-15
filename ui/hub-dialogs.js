// Modal dialog for creating a new GitHub issue directly from the Agentic Hub (`ui/hub-view.js`).

import { el, isComposing, uiIcon } from "./dom.js";
import { parseIssueLabels } from "./hub.js";

export function openCreateIssueModal({ dialog, repos, defaultRepo, fetchJson, onCreated }) {
  if (!dialog || repos.length === 0) return;

  const header = el("header", "note-dialog-header");
  const titleHead = el("h2", "note-dialog-title", "New Issue");
  titleHead.id = "hub-issue-dialog-title";
  const closeBtn = el("button", "icon-button");
  closeBtn.type = "button";
  closeBtn.setAttribute("aria-label", "Close");
  closeBtn.append(uiIcon("close"));
  header.append(titleHead, closeBtn);

  const form = el("form", "hub-issue-form");
  form.noValidate = true;

  const repoField = el("label", "hub-issue-field");
  const repoSelect = el("select", "select hub-issue-select");
  repoSelect.id = "hub-issue-repo";
  for (const r of repos) {
    const opt = el("option", "", r.branch ? `${r.name} (${r.branch})` : r.name);
    opt.value = r.path;
    repoSelect.append(opt);
  }
  repoSelect.value = defaultRepo;
  repoField.append(el("span", "hub-issue-label", "Repository"), repoSelect);

  const titleField = el("label", "hub-issue-field");
  const titleInput = el("input", "field hub-issue-input");
  titleInput.id = "hub-issue-title";
  titleInput.type = "text";
  titleInput.placeholder = "Short summary of the bug or missing feature…";
  titleInput.autocomplete = "off";
  titleField.append(el("span", "hub-issue-label", "Title"), titleInput);

  const bodyField = el("label", "hub-issue-field");
  const bodyInput = el("textarea", "field hub-issue-textarea");
  bodyInput.id = "hub-issue-body";
  bodyInput.rows = 7;
  bodyInput.placeholder =
    "Describe what you found, steps to reproduce, or what should be implemented (Markdown supported)…";
  bodyField.append(el("span", "hub-issue-label", "Description"), bodyInput);

  const labelsField = el("label", "hub-issue-field");
  const labelsInput = el("input", "field hub-issue-input");
  labelsInput.id = "hub-issue-labels";
  labelsInput.type = "text";
  labelsInput.placeholder = "bug, enhancement (optional, comma-separated)";
  labelsInput.autocomplete = "off";
  labelsField.append(el("span", "hub-issue-label", "Labels"), labelsInput);

  const errorEl = el("div", "hub-issue-error");
  errorEl.setAttribute("role", "alert");
  errorEl.hidden = true;

  const footer = el("footer", "hub-issue-foot");
  const hint = el("span", "hub-issue-shortcut", "⌘↵ to create");
  const actions = el("div", "hub-issue-actions");
  const cancelBtn = el("button", "button", "Cancel");
  cancelBtn.type = "button";
  const submitBtn = el("button", "button primary hub-icon-btn");
  submitBtn.type = "submit";
  const submitLabel = el("span", "", "Create Issue");
  submitBtn.append(uiIcon("plus"), submitLabel);
  actions.append(cancelBtn, submitBtn);
  footer.append(hint, actions);

  form.append(repoField, titleField, bodyField, labelsField, errorEl, footer);
  dialog.replaceChildren(header, form);

  let submitting = false;
  const setBusy = (busy) => {
    submitting = busy;
    repoSelect.disabled = busy;
    titleInput.disabled = busy;
    bodyInput.disabled = busy;
    labelsInput.disabled = busy;
    cancelBtn.disabled = busy;
    closeBtn.disabled = busy;
    submitBtn.disabled = busy;
    submitLabel.textContent = busy ? "Creating…" : "Create Issue";
  };

  const hasDraft = () => Boolean(titleInput.value.trim() || bodyInput.value.trim());
  let confirmDiscard = false;
  const tryCloseWithGuard = () => {
    if (submitting) return false;
    if (hasDraft() && !confirmDiscard) {
      confirmDiscard = true;
      errorEl.textContent = "Unsaved issue draft — press Cancel or Esc again to discard.";
      errorEl.hidden = false;
      return false;
    }
    if (dialog.open) dialog.close();
    return true;
  };
  const resetConfirmDiscard = () => {
    if (confirmDiscard) {
      confirmDiscard = false;
      errorEl.hidden = true;
      errorEl.textContent = "";
    }
  };
  titleInput.addEventListener("input", resetConfirmDiscard);
  bodyInput.addEventListener("input", resetConfirmDiscard);

  closeBtn.addEventListener("click", tryCloseWithGuard);
  cancelBtn.addEventListener("click", tryCloseWithGuard);

  const submit = async () => {
    if (submitting) return;
    const title = titleInput.value.trim();
    if (!title) {
      errorEl.textContent = "Please enter an issue title.";
      errorEl.hidden = false;
      titleInput.focus();
      return;
    }
    errorEl.hidden = true;
    setBusy(true);
    try {
      const reply = await fetchJson("api/hub/issues", {
        method: "POST",
        body: JSON.stringify({
          repo: repoSelect.value,
          title,
          body: bodyInput.value,
          labels: parseIssueLabels(labelsInput.value),
        }),
      });
      onCreated(reply, repoSelect.value);
      setBusy(false);
      if (dialog.open) dialog.close();
    } catch (error) {
      setBusy(false);
      errorEl.textContent = String(error?.message ?? error);
      errorEl.hidden = false;
    }
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void submit();
  });
  form.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      void submit();
    }
  });
  const onBackdropClick = (event) => {
    if (event.target === dialog) tryCloseWithGuard();
  };
  const onCancel = (event) => {
    if (submitting || !tryCloseWithGuard()) event.preventDefault();
  };
  // On the press, not the click: a drag that selects text in the form and ends outside the
  // panel clicks the dialog element too, and must not close it with the draft.
  dialog.addEventListener("mousedown", onBackdropClick);
  dialog.addEventListener("cancel", onCancel);
  dialog.addEventListener(
    "close",
    () => {
      dialog.removeEventListener("mousedown", onBackdropClick);
      dialog.removeEventListener("cancel", onCancel);
    },
    { once: true },
  );

  if (!dialog.open) dialog.showModal();
  titleInput.focus();
}
