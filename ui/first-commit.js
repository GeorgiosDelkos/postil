// The first commit of a project that has none. An agent works on a branch, which starts from a
// commit, so the server refuses to start one there, before anything is kept of it. The page then
// offers to make that commit (`Repo::make_first_commit`, src/repo.rs), and asks again.

import { el } from "./dom.js";
import { openFormSheet } from "./form-sheet.js";
import { repoRoute } from "./hub.js";

let asking = null;

// `fetch`, for a request that starts an agent in the repository at `repoPath`, or in the open
// project without it. Resolves to the refusal when the engineer makes no first commit.
export async function fetchFromCommit(route, init, repoPath = null) {
  const response = await fetch(route, init);
  if (response.ok || response.headers.get("x-postil-refused") !== "no-commit") return response;

  // One sheet at a time: a second start waits for the same answer.
  asking ??= askFirstCommit(repoPath).finally(() => {
    asking = null;
  });

  return (await asking) ? fetch(route, init) : response;
}

// Resolves to whether the commit was made, once the sheet is closed.
function askFirstCommit(repoPath) {
  const dialog = document.getElementById("first-commit-sheet");
  let made = false;

  return new Promise((resolve) => {
    dialog.addEventListener("close", () => resolve(made), { once: true });
    openFormSheet({
      dialog,
      title: "Make a first commit?",
      fields: [
        el(
          "p",
          "sheet-note",
          "This project has no commit yet, and an agent works on a branch that starts from one. Postil can make an empty first commit and go on.",
        ),
        el(
          "p",
          "sheet-hint",
          "Your files stay as they are, uncommitted, and the agent does not see them. If it should, close this and commit them yourself first.",
        ),
      ],
      action: "Make it and go on",
      actionBusy: "Committing…",
      async submit() {
        const response = await fetch(repoRoute("api/first-commit", repoPath), { method: "POST" });
        if (!response.ok) throw new Error(await response.text());

        made = true;
      },
    });
  });
}
