// Parts that dialogs share: a diff, a Review section, the warning an ask shows, and an
// agent's Markdown.

import { el } from "./dom.js";
import { markdownBlocks, partLines } from "./run.js";

// A diff as lines marked removed, added or unchanged (run.js, `partLines`).
export function diffView(diff) {
  const view = el("pre", "tool-diff");
  const marks = { same: "  ", del: "- ", add: "+ " };
  for (const line of partLines(diff)) {
    view.append(el("span", line.kind, `${marks[line.kind]}${line.text}\n`));
  }
  return view;
}

// A Review section, its label `title` and the button that starts the settings' reviewers,
// `names` in order, with `start()`. The button says "Review again" once the run has a review
// (`reviewed`), and is off while `busy` (a run is under way) or with no reviewers set. Below
// the label, before any review, a line says who would review.
export function reviewSection(title, { reviewed, names, busy, start, hintClass }) {
  const part = el("section", "note-dialog-section");
  const label = el("div", "note-dialog-label");
  label.append(el("span", "", title));
  const button = el("button", "button", reviewed ? "Review again" : "Review");
  button.type = "button";
  button.disabled = busy || names.length === 0;
  button.title = names.length
    ? `Reviewers in order: ${names.join(", ")}`
    : "Add reviewers in Settings first";
  button.addEventListener("click", () => {
    // Once: a second click would only be refused, as a run is then under way.
    button.disabled = true;
    start();
  });
  label.append(button);
  part.append(label);
  if (!reviewed) {
    const hint = names.length
      ? `Not reviewed yet. Reviewers: ${names.join(", ")}.`
      : "Not reviewed yet. Add reviewers in Settings.";
    part.append(el("div", hintClass, hint));
  }
  return part;
}

// What an ask says when the working tree has changes since the last commit, from
// `GET api/run/uncommitted` (src/site.rs, `UncommittedView`): the agent reads the last
// commit, and when the asked file is among the changes, its lines there may differ
// (docs/review-assist.md, "Where read-only agents run"). Null when clean.
export function askWarning(reply) {
  if (reply.uncommitted === 0) return null;
  const warning = el("div", "send-warning");
  if (reply.uncommitted === null) {
    const unknown = `Could not check your working tree for uncommitted changes (${reply.uncommittedError}). The agent reads the last commit.`;
    warning.append(el("div", "", unknown));
    return warning;
  }
  const changes = reply.uncommitted === 1 ? "1 change" : `${reply.uncommitted} changes`;
  warning.append(
    el(
      "div",
      "",
      `Your working tree has ${changes} since the last commit. The agent reads that commit and does not see them.`,
    ),
  );
  if (reply.uncommittedNoted.length) {
    warning.append(
      el("div", "", `${reply.uncommittedNoted[0]} is among them: its lines may differ there.`),
    );
  }
  return warning;
}

// Fills `view` with Markdown as elements, built node by node: its text is never parsed as HTML.
// Styled by `.run-message` or `.hub-prose` in app.css.
export function fillMarkdown(view, text) {
  view.replaceChildren();
  for (const block of markdownBlocks(text.trim())) {
    if (block.type === "code") {
      if (block.lang) {
        const wrap = el("div", "md-code-wrap");
        wrap.append(el("span", "md-code-lang", block.lang), el("pre", "run-code", block.text));
        view.append(wrap);
      } else {
        view.append(el("pre", "run-code", block.text));
      }
    } else if (block.type === "hr") {
      view.append(el("hr", "md-hr"));
    } else if (block.type === "quote") {
      const bq = el("blockquote", "md-quote");
      bq.append(inlineView("p", block.inline));
      view.append(bq);
    } else if (block.type === "list") {
      const list = el(block.ordered ? "ol" : "ul");
      for (const item of block.items) {
        const first = item[0];
        const task =
          !block.ordered && first?.type === "text"
            ? first.text.match(/^\[([ xX])\]\s+(.*)$/s)
            : null;
        if (task) {
          const checked = task[1].toLowerCase() === "x";
          const li = el("li", `md-task${checked ? " checked" : ""}`);
          const box = el("span", "md-task-box", checked ? "✓" : "");
          box.setAttribute("aria-hidden", "true");
          const rest = [{ type: "text", text: task[2] }, ...item.slice(1)];
          li.append(box, inlineView("span", rest));
          list.append(li);
        } else {
          list.append(inlineView("li", item));
        }
      }
      view.append(list);
    } else if (block.type === "heading") {
      const tag = block.level <= 1 ? "h2" : block.level === 2 ? "h3" : "h4";
      view.append(inlineView(tag, block.inline));
    } else {
      view.append(inlineView("p", block.inline));
    }
  }
}

function inlineView(tag, parts) {
  const node = el(tag);
  for (const part of parts) {
    if (part.type === "link") {
      const a = el("a", "md-link", part.text);
      a.href = part.href;
      a.target = "_blank";
      a.rel = "noopener noreferrer";
      node.append(a);
    } else {
      const wrap = { code: "code", strong: "strong", em: "em" }[part.type];
      node.append(wrap ? el(wrap, "", part.text) : part.text);
    }
  }
  return node;
}
