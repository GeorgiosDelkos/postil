// The one sheet that starts something new, an issue or a plan, with the project and the labels
// behind icons. A plan has its title first and the details if any. An issue has one field, what
// it is: an agent reads the code and writes its title and its text. Picking the other kind keeps
// what is typed.

import { iconButton } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { formField, openFormSheet } from "./form-sheet.js";
import { parseIssueLabels } from "./hub.js";

const KINDS = {
  issue: {
    icon: "issue",
    label: "Issue",
    title: "New issue",
    ask: "What is the issue? Say it as you would to a colleague: what is wrong or wanted, and where you saw it.",
  },
  plan: { icon: "plan", label: "Plan", title: "New plan", ask: "What should it do?" },
};

// `kind` is what it starts as. `repos` are the projects it can be for, `repo` the path of the
// one chosen. `create({ repo, title, body, labels, start })` makes it, `start` whether a plan is
// to be drafted at once, and `switchKind(typed)` opens the sheet again as the other kind with
// what was typed, `{ repo, title, body, labels }`. An issue has no title: all of it is `body`.
// `planner` is the plan's row for who plans it (`plannerField`, plan-agents.js), and `pick` what
// was picked there, which an issue's sheet keeps for the way back.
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
  planner = null,
  pick = null,
}) {
  const now = KINDS[kind];
  const whole = kind === "issue";
  const titleField = formField("input", { label: "Title", placeholder: now.ask, value: title });
  const bodyField = formField("textarea", {
    label: whole ? "What the issue is" : "Details",
    placeholder: whole ? now.ask : "Details, if any",
    // A plan's title and details, brought over, are both what the issue is.
    value: whole ? [title.trim(), body.trim()].filter(Boolean).join("\n\n") : body,
    rows: whole ? 8 : 5,
  });
  const said = el(
    "p",
    "sheet-hint",
    "An agent reads the code, writes the title and the text, and opens the issue on GitHub.",
  );
  const labelsField = formField("input", {
    label: "Labels",
    placeholder: "Labels, with commas between them",
    value: labels.join(", "),
  });
  labelsField.hidden = labels.length === 0;

  const typed = () => ({
    repo: project.value,
    title: whole ? "" : titleField.value,
    body: bodyField.value,
    labels: parseIssueLabels(labelsField.value),
    pick: planner ? planner.picked() : pick,
  });

  const middle = switchKind
    ? Object.entries(KINDS).map(([key, { icon, label }]) =>
        iconButton(
          icon,
          label,
          () => {
            if (key === kind) return;

            const kept = typed();
            planner?.close();
            switchKind(kept);
          },
          {
            pressed: key === kind,
          },
        ),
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
    fields: whole
      ? [bodyField, said, labelsField]
      : [titleField, bodyField, ...(planner ? [planner.node] : []), labelsField],
    tools,
    action: whole ? "Write it" : "Create",
    tone: kind,
    actionBusy: whole ? "Starting…" : "Creating…",
    isDraft: () => Boolean(typed().title.trim() || bodyField.value.trim()),
    submit() {
      const it = typed();
      if (whole && !it.body.trim()) {
        bodyField.focus();

        return "Say what the issue is first.";
      }

      if (!whole && !it.title.trim()) {
        titleField.focus();

        return "Give it a title first.";
      }

      return create({ ...it, title: it.title.trim(), start });
    },
    focus: whole ? bodyField : titleField,
  });
}
