// What the send step (send-step.js) draws of `GET api/run/preview`: the prompt as the agent
// receives it, and what to know before sending.

import { el } from "./dom.js";
import { promptLines } from "./run.js";

// The prompt, then the files linked after it, as the Rust process links them: a folder note's
// folder is named in the text only.
export function promptParts({ prompt, files }) {
  const text = el("pre", "prompt-text");
  for (const line of promptLines(prompt)) {
    text.append(el("span", `prompt-${line.kind}`, `${line.text}\n`));
  }

  if (files.length === 0) return [text];

  const links = el("div", "prompt-links");
  links.append(el("span", "prompt-links-label", "Linked files"));
  for (const path of files) links.append(el("span", "prompt-link", path));

  return [text, links];
}

// What the send step says when the working tree has changes since the last commit: the
// thread starts from that commit and does not see them, and a noted file among them may not
// have the note's lines in the agent's copy (docs/design.md, "Threads"). Null when clean.
export function uncommittedWarning({ uncommitted, uncommittedError, uncommittedNoted }) {
  if (uncommitted === 0) return null;

  // `git status` failed: the tree is not known to be clean, so the step does not say it is.
  if (uncommitted === null) {
    return warningOf(
      `Could not check your working tree for uncommitted changes (${uncommittedError}). The thread starts from the last commit.`,
    );
  }

  const changes = uncommitted === 1 ? "1 change" : `${uncommitted} changes`;
  const said = `Your working tree has ${changes} since the last commit. The thread starts from that commit and does not see them.`;
  if (uncommittedNoted.length === 0) return warningOf(said);

  return warningOf(
    said,
    `Changed among the noted files: ${uncommittedNoted.join(", ")}. The agent's copy may not have their notes' lines, or the file at all.`,
  );
}

function warningOf(...lines) {
  const warning = el("div", "send-warning");
  warning.append(...lines.map((line) => el("div", "", line)));

  return warning;
}
