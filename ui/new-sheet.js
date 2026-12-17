// The one sheet that starts something new, an issue or a plan: its title first, the details if
// any, and the project and the labels behind icons. Picking the other kind keeps what is typed.

import { iconButton } from "./cockpit-parts.js";
import { el, uiIcon } from "./dom.js";
import { formField, openFormSheet } from "./form-sheet.js";
import { parseIssueLabels } from "./hub.js";

const KINDS = {
  issue: { icon: "issue", label: "Issue", title: "New issue", ask: "What is wrong?" },
  plan: { icon: "plan", label: "Plan", title: "New plan", ask: "What should it do?" },
};

// `kind` is what it starts as. `repos` are the projects it can be for, `repo` the path of the
// one chosen. `create({ repo, title, body, labels, start })` makes it, `start` whether a plan is
// to be drafted at once, and `switchKind(typed)` opens the sheet again as the other kind with
// what was typed, `{ repo, title, body, labels }`.
export function openNewSheet({
  dialog,
  kind,
  repos,
  repo,
  title = "",
  body = "",
  labels = [],
  create,
  switchKind = null,
}) {
  const now = KINDS[kind];
  const titleField = formField("input", { label: "Title", placeholder: now.ask, value: title });
  const bodyField = formField("textarea", {
    label: "Details",
    placeholder: "Details, if any",
    value: body,
    rows: 5,
  });
  const labelsField = formField("input", {
    label: "Labels",
    placeholder: "Labels, with commas between them",
    value: labels.join(", "),
  });
  labelsField.hidden = labels.length === 0;

  const typed = () => ({
    repo: project.value,
    title: titleField.value,
    body: bodyField.value,
    labels: parseIssueLabels(labelsField.value),
  });

  const middle = switchKind
    ? Object.entries(KINDS).map(([key, { icon, label }]) =>
        iconButton(icon, label, () => key !== kind && switchKind(typed()), {
          pressed: key === kind,
        }),
      )
    : [];

  // The project: its name beside the icon, and the system's menu over both.
  const project = el("select", "picker-select");
  project.setAttribute("aria-label", "Project");
  for (const each of repos) {
    const option = el("option", "", each.name);
    option.value = each.path;
    project.append(option);
  }
  project.value = repo;
  const name = el("span", "picker-text");
  const drawName = () => {
    name.textContent = repos.find(({ path }) => path === project.value)?.name ?? "";
  };
  drawName();
  project.addEventListener("change", drawName);
  const where = el("span", "picker sheet-project");
  where.title = "The project it is for";
  where.append(uiIcon("folder"), name, project);

  const tag = iconButton(
    "tag",
    "Labels",
    () => {
      labelsField.hidden = !labelsField.hidden;
      tag.setAttribute("aria-expanded", String(!labelsField.hidden));
      if (!labelsField.hidden) labelsField.focus();
    },
    {},
  );
  tag.setAttribute("aria-expanded", String(!labelsField.hidden));
  const tools = [where, tag];

  let start = kind === "plan";
  if (kind === "plan") {
    const draft = iconButton(
      "bolt",
      "Draft it at once, with an agent that only reads",
      () => {
        start = !start;
        draft.setAttribute("aria-pressed", String(start));
      },
      { pressed: start },
    );
    tools.push(draft);
  }

  openFormSheet({
    dialog,
    title: now.title,
    middle,
    fields: [titleField, bodyField, labelsField],
    tools,
    action: "Create",
    actionBusy: "Creating…",
    isDraft: () => Boolean(titleField.value.trim() || bodyField.value.trim()),
    submit() {
      const it = typed();
      if (!it.title.trim()) {
        titleField.focus();
        return "Give it a title first.";
      }
      return create({ ...it, title: it.title.trim(), start });
    },
    focus: titleField,
  });
}
