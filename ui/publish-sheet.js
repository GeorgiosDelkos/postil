// The sheet that puts a project with no remote on GitHub, for the Hub to list it. Opening such a
// project asks once; the Hub's banner opens it again.

import { iconButton } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { formField, openFormSheet } from "./form-sheet.js";

const VISIBILITIES = [
  [false, "lock", "Private", "Private: only you, and those you invite, can see it."],
  [true, "users", "Public", "Public: anyone can see it."],
];

// A name GitHub takes for the folder `name`: it keeps letters, digits, "-", "_" and ".".
export function repoNameFor(name) {
  return name.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^[-.]+|-+$/g, "");
}

// What goes to GitHub with the repository, and what does not, for `repo` (`api/repo`'s reply).
export function pushedText(repo) {
  if (!repo.localOnly?.head) {
    return "Nothing is committed yet, so it starts empty. Your files stay on this Mac until you commit and push them.";
  }
  if (!repo.branch) return "No branch is checked out, so it starts empty.";

  const changed = Object.keys(repo.fileStatus ?? {}).length > 0;
  const left = changed ? " Changes you have not committed stay on this Mac." : "";

  return `Branch ${repo.branch} is pushed to it, with its commits.${left}`;
}

// `publish({ root, name, public, shown })` makes the repository, and rejects with why it was not
// made. `shown` is what the sheet says is pushed: the server refuses to push anything else.
export function openPublishSheet({ dialog, repo, publish }) {
  const name = formField("input", {
    label: "Repository name",
    placeholder: "Repository name, or organization/name",
    value: repoNameFor(repo.name),
  });
  name.spellcheck = false;
  const seen = el("p", "sheet-hint");
  const shown = { branch: repo.branch, head: repo.localOnly?.head ?? null };
  let isPublic = false;

  const choices = VISIBILITIES.map(([value, icon, label, says]) => {
    const button = iconButton(icon, says, () => choose(value));
    button.setAttribute("aria-label", label);

    return button;
  });

  function choose(value) {
    isPublic = value;
    VISIBILITIES.forEach(([each, , , says], index) => {
      choices[index].setAttribute("aria-pressed", String(each === value));
      if (each === value) seen.textContent = says;
    });
  }
  choose(false);

  openFormSheet({
    dialog,
    title: "Create a GitHub repository",
    fields: [
      el(
        "p",
        "sheet-note",
        `${repo.name} has no repository on GitHub, so the Hub has no issues or pull requests to show for it. Postil can create one with your GitHub sign-in.`,
      ),
      name,
      seen,
      el("p", "sheet-hint", pushedText(repo)),
    ],
    tools: choices,
    action: "Create repository",
    actionBusy: "Creating…",
    submit() {
      const typed = name.value.trim();
      if (!typed) return "Give the repository a name.";

      return publish({ root: repo.root, name: typed, public: isPublic, shown });
    },
    focus: name,
  });
}
