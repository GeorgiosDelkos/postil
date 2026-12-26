// The findings of a review of a pull request, and the comments written on its diff, as cards the
// engineer keeps, edits or removes before the review is posted.

import { el, plainButton, postilCheckbox } from "./dom.js";
import { markdownView } from "./markdown-view.js";
import { sideLabel } from "./pr-review-diff.js";
import { textOf } from "./pr-review-drafts.js";
import { reviewEditor } from "./pr-review-editor.js";
import { noFindingsText } from "./reviews-overview.js";
import { showToast } from "./toast.js";

const cardButton = (label, run, disabled) => {
  const button = plainButton("button work-finding-btn", label);
  button.disabled = disabled;
  button.addEventListener("click", run);

  return button;
};

const tag = (text, tone = "muted") => el("span", `work-verdict-pill tone-${tone}`, text);

// A section of cards headed `title`, with `count` beside it and `end` at the right. `read` names it
// for the page to hold it in place as it is read (runs-view.js, `partBeingRead`).
function cardSection(read, title, count, end = []) {
  const section = el("section", "runs-detail-section work-findings-section");
  section.dataset.read = read;
  const head = el("div", "work-section-head");
  const group = el("div", "work-section-title-group");
  group.append(el("div", "hub-subhead", title), el("span", "work-count-pill", String(count)));
  head.append(group, ...end);
  section.append(head);

  return section;
}

function cardList(cards) {
  const list = el("div", "runs-findings-list work-findings-list");
  list.append(...cards);

  return list;
}

function card(className, { meta, actions, body }) {
  const node = el("article", `runs-finding-card ${className}`);
  const head = el("div", "runs-finding-head");
  const metaEl = el("div", "runs-finding-meta");
  metaEl.append(...meta);
  head.append(metaEl);
  if (actions.length > 0) {
    const actionsEl = el("div", "runs-finding-actions");
    actionsEl.append(...actions);
    head.append(actionsEl);
  }

  const bodyEl = el("div", "runs-finding-body");
  bodyEl.append(body);
  node.append(head, bodyEl);

  return node;
}

// Whether a card of `holder` is being edited and its text is not saved, which is said: it is to be
// saved or cancelled first. One emptied has nothing to lose, but `isPosting` holds it too: its
// text of before would be posted.
export function holdsEdit({ editing }, { isPosting = false } = {}) {
  if (!editing) return false;

  const text = editing.text.trim();
  if (text === editing.was.trim() || (!text && !isPosting)) return false;

  showToast("Save or cancel the text you are editing first.", "you");

  return true;
}

// The editor of a card; `holder.editing` is what it edits, `was` its text before and `text` the
// text so far. `busy` is whether the review is being posted: it takes no words then, which would
// go neither with it nor stay.
function cardEditor(holder, { rows, focusKey, before, busy, onSave, onRedraw }) {
  const close = () => {
    holder.editing = null;
    onRedraw();
  };

  return reviewEditor({
    className: "work-finding-editor",
    rows,
    focusKey,
    text: holder.editing.text,
    writing: holder.editing,
    busy,
    saveLabel: "Save",
    before,
    onInput(text) {
      if (holder.editing) holder.editing.text = text;
    },
    onSave(text) {
      holder.editing = null;
      onSave(text);
    },
    onCancel: close,
    onEscape() {
      if (!holdsEdit(holder)) close();
    },
  });
}

// The section of the agents' findings of review `pr`. `controls` stand at the end of its head,
// `busy` is whether the review is being posted, `onKept` runs after one is ticked or not, and
// `showPlace(path, line)` goes to where one is.
export function findingsSection(pr, drafts, { controls, busy, onKept, showPlace, onRedraw }) {
  const findings = pr.findings ?? [];
  let end = [];
  if (findings.length > 0) {
    const stats = el("div", "work-findings-stats");
    stats.append(...controls);
    end = [stats];
  }

  const section = cardSection("findings", "Agent Findings", findings.length, end);
  section.append(
    findings.length === 0
      ? el("p", "empty work-empty-inline", noFindingsText(pr.status))
      : cardList(
          findings.map((finding) =>
            findingCard(pr, finding, drafts.draftOf(pr), { busy, onKept, showPlace, onRedraw }),
          ),
        ),
  );

  return section;
}

function findingCard(pr, finding, draft, { busy, onKept, showPlace, onRedraw }) {
  const { id, path, line, memory } = finding;
  const written = textOf(finding);
  const text = draft.edits.get(id) ?? written;
  const isEdited = draft.edits.has(id);
  const isEditing = draft.editing?.id === id;
  const isKept = !draft.excluded.has(id);
  const checkbox = postilCheckbox({
    checked: isKept,
    disabled: busy,
    ariaLabel: `Include finding ${id}`,
    onChange(checked) {
      if (checked) draft.excluded.delete(id);
      else draft.excluded.add(id);
      node.classList.toggle("is-excluded", !checked);
      onKept();
    },
  });
  const meta = [checkbox, el("span", "run-id work-finding-id", id)];
  if (path) {
    const where = line ? `${path}:${line}` : path;
    const place = plainButton("runs-finding-where is-link", where);
    place.title = `Jump to ${where}`;
    place.addEventListener("click", () => showPlace(path, line ?? null));
    meta.push(place);
  } else {
    meta.push(tag("Summary comment"));
  }

  if (memory) meta.push(tag(memory));
  if (isEdited) meta.push(tag("Edited", "accent"));

  const edit = () => {
    if (holdsEdit(draft)) return;

    draft.editing = { id, text, was: text };
    onRedraw();
  };
  const reset = () => {
    draft.edits.delete(id);
    draft.editing = null;
    onRedraw();
  };
  const editor = () => {
    const resetButton = plainButton("button", "Reset");
    resetButton.addEventListener("click", reset);

    return cardEditor(draft, {
      rows: 4,
      focusKey: `finding-edit:${pr.id}:${id}`,
      before: isEdited ? [resetButton] : [],
      busy,
      onSave(changed) {
        if (changed === written) draft.edits.delete(id);
        else draft.edits.set(id, changed);
        onRedraw();
      },
      onRedraw,
    });
  };
  const node = card(`work-pr-finding-card${isKept ? "" : " is-excluded"}`, {
    meta,
    actions: isEditing ? [] : [cardButton("Edit", edit, busy)],
    body: isEditing ? editor() : markdownView(text, "hub-prose"),
  });

  return node;
}

// The section of the comments written on the diff of review `pr`, or null when there is none and
// they could be read. `busy` is as for the findings, and `error` what the page says already.
export function commentsSection(pr, drafts, { busy, error, onRetry, onRedraw }) {
  const pull = drafts.pullOf(pr.number);
  if (pull.comments.length === 0 && !pull.error) return null;

  const section = cardSection("comments", "Manual PR Diff Comments", pull.comments.length);
  if (pull.error) {
    const banner = el("div", "hub-banner tone-error");
    const says = error === pull.error ? "Could not load saved manual comments." : pull.error;
    const retry = plainButton("button", "Retry");
    retry.addEventListener("click", onRetry);
    banner.append(el("span", "", says), retry);
    section.append(banner);
  }

  if (pull.comments.length > 0) {
    section.append(
      cardList(
        pull.comments.map((comment, index) =>
          commentCard(pr, comment, index, { pull, drafts, busy, onRedraw }),
        ),
      ),
    );
  }

  return section;
}

function commentCard(pr, comment, index, { pull, drafts, busy, onRedraw }) {
  const isEditing = pull.editing?.index === index;
  const edit = () => {
    if (holdsEdit(pull)) return;

    pull.editing = { index, text: comment.body, was: comment.body };
    onRedraw();
  };
  const remove = () => {
    if (pull.editing?.index === index) pull.editing = null;
    else if (pull.editing?.index > index) pull.editing.index -= 1;

    drafts.saveComments(
      pr.number,
      pull.comments.filter((_, at) => at !== index),
    );
  };
  const editor = () =>
    cardEditor(pull, {
      rows: 3,
      focusKey: `manual-comment-edit:${pr.number}:${index}`,
      busy,
      onSave(text) {
        drafts.saveComments(
          pr.number,
          pull.comments.map((item, at) => (at === index ? { ...item, body: text.trim() } : item)),
        );
      },
      onRedraw,
    });

  return card("work-pr-comment-card", {
    meta: [
      el("span", "runs-finding-where", `${comment.path}:${comment.line}`),
      tag(sideLabel(comment.side)),
    ],
    actions: [
      ...(isEditing ? [] : [cardButton("Edit", edit, busy)]),
      cardButton("Remove", remove, busy),
    ],
    body: isEditing ? editor() : markdownView(comment.body, "hub-prose"),
  });
}
