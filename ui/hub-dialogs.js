// The sheet that closes a GitHub issue from the Hub (`ui/hub-item-actions.js`).

import { iconButton } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { formField, openFormSheet } from "./form-sheet.js";
import { draftCloseIssueComment, openPrInfo } from "./hub.js";

const REASONS = [
  ["completed", "check", "Done", "It is fixed in the code"],
  ["not_planned", "close", "Not planned", "It no longer matters"],
];

export function openCloseIssueModal({ dialog, item, fetchJson, onClosed }) {
  if (!dialog || !item || dialog.open) return;

  const draft = draftCloseIssueComment(item);
  const openPr = openPrInfo(item);
  let { reason } = draft;
  const comment = formField("textarea", {
    label: "Comment",
    placeholder: "What to say on the issue, if anything",
    value: draft.comment,
    rows: 7,
  });
  const fields = [comment];
  if (openPr?.state === "open") {
    const pr = openPr.number ? `#${openPr.number}` : "A pull request";
    fields.unshift(el("p", "sheet-note tone-you", `${pr} is still open for this issue.`));
  }

  const reasons = REASONS.map(([value, icon, label, why]) => {
    const button = iconButton(
      icon,
      `${label}: ${why}`,
      () => {
        reason = value;
        REASONS.forEach(([each], index) =>
          reasons[index].setAttribute("aria-pressed", String(each === reason)),
        );
      },
      { pressed: value === reason },
    );
    button.setAttribute("aria-label", label);
    return button;
  });

  openFormSheet({
    dialog,
    title: `Close #${item.number}`,
    fields,
    tools: reasons,
    action: "Close issue",
    actionBusy: "Closing…",
    isDraft: () => comment.value !== draft.comment || reason !== draft.reason,
    async submit() {
      const reply = await fetchJson("api/hub/issues/close", {
        method: "POST",
        body: JSON.stringify({
          repo: item.repoPath,
          number: item.number,
          reason,
          comment: comment.value,
        }),
      });
      onClosed(reply, { postedComment: comment.value.trim().length > 0 });
    },
    focus: comment,
  });
}
