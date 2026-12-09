// Parts that dialogs share: a diff, a Review section, the summary a run or a pipeline leads
// with, the warning an ask shows, and an agent's Markdown.

import { closeButton, el } from "./dom.js";
import { renderMermaidBlock } from "./mermaid.js";
import { markdownBlocks, partLines } from "./run.js";

// A dialog's header: `lead` (an icon) before the title `title`, whose id `titleId` labels the
// dialog and whose `titleClass` adds to its own, then `where` in muted text, and at the right
// end `actions` before the close button, which runs `onClose`.
export function dialogHeader({
  title,
  titleId,
  titleClass = "",
  where,
  lead = [],
  actions = [],
  onClose,
}) {
  const head = el("header", "note-dialog-header");
  const heading = el("h2", `note-dialog-title ${titleClass}`.trim(), title);
  heading.id = titleId;
  const right = el("span", "note-dialog-actions");
  right.append(...actions, closeButton(onClose));
  head.append(...lead, heading, el("span", "note-dialog-where", where), right);
  return head;
}

// A dialog's section: its label `label` above `content`.
export function dialogSection(label, ...content) {
  const part = el("section", "note-dialog-section");
  const heading = el("div", "note-dialog-label");
  heading.append(el("span", "", label));
  part.append(heading, ...content);
  return part;
}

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

// The box a run's dialog, its Runs detail and a pipeline's detail lead with, as a pull request's
// page on GitHub leads with its checks: `summary` from status.js (`runSummary`,
// `pipelineSummary`), drawn as its status in words, a bar, and its facts as chips. The bar
// fills to `progress`, runs on while that is null, or shows one segment per stage when there
// are `segments`. `meta`, when given, is a node beside the status (the time it took, say).
export function summaryBox({ tone, text, progress, segments, facts }, meta = null) {
  const box = el("section", `run-summary summary-${tone}`);
  const head = el("div", "run-summary-head");
  head.append(el("span", "run-summary-text", text));
  if (meta) head.append(meta);
  const bar = el("div", "run-progress");
  bar.setAttribute("role", "progressbar");
  bar.setAttribute("aria-label", text);
  bar.setAttribute("aria-valuemin", "0");
  bar.setAttribute("aria-valuemax", "100");
  if (segments?.length) {
    bar.classList.add("segmented");
    for (const segment of segments)
      bar.append(el("span", `run-progress-segment summary-${segment}`));
  } else if (progress === null) {
    bar.classList.add("indeterminate");
    bar.append(el("span", "run-progress-fill"));
  } else {
    const fill = el("span", "run-progress-fill");
    fill.style.width = `${Math.round(progress * 100)}%`;
    bar.append(fill);
  }
  if (progress !== null) bar.setAttribute("aria-valuenow", String(Math.round(progress * 100)));
  box.append(head, bar);
  if (facts.length) {
    const chips = el("div", "run-summary-facts");
    for (const fact of facts)
      chips.append(el("span", `run-summary-fact tone-${fact.tone}`, fact.label));
    box.append(chips);
  }
  return box;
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

const ALERT_TITLES = {
  note: "Note",
  tip: "Tip",
  important: "Important",
  warning: "Warning",
  caution: "Caution",
};

// Fills `view` with Markdown as elements, built node by node: its text is never parsed as HTML.
// Styled by `.run-message` or `.hub-prose` in app.css.
// What `fillMarkdown` drew last in each view: per block, its source and its nodes.
const drawnBlocks = new WeakMap();

// A view filled again (a streaming reply, a frame at a time) keeps the nodes of the blocks
// that did not change, and draws only from the first that did: a finished Mermaid diagram is
// not laid out again on every frame, and keeps its Diagram or Source choice.
export function fillMarkdown(view, text) {
  const blocks = markdownBlocks(text.trim());
  const keys = blocks.map((block) => JSON.stringify(block));
  const before = drawnBlocks.get(view) ?? [];
  // Nodes someone else moved or removed since: start over.
  const intact = before.every((drawn) => drawn.nodes.every((node) => node.parentNode === view));
  let same = 0;
  if (intact) {
    while (same < before.length && same < keys.length && before[same].key === keys[same]) {
      same += 1;
    }
    for (const stale of before.slice(same)) for (const node of stale.nodes) node.remove();
  } else {
    view.replaceChildren();
  }
  if (before.length === 0) view.replaceChildren();
  const drawn = before.slice(0, same);
  for (let index = same; index < blocks.length; index += 1) {
    const start = view.childNodes.length;
    appendBlocks(view, [blocks[index]]);
    drawn.push({ key: keys[index], nodes: [...view.childNodes].slice(start) });
  }
  drawnBlocks.set(view, drawn);
}

function appendBlocks(view, blocks) {
  for (const block of blocks) {
    if (block.type === "code") {
      if (block.lang.toLowerCase() === "mermaid") {
        const diagram = renderMermaidBlock(block.text);
        if (diagram) {
          view.append(diagram);
          continue;
        }
      }
      if (block.lang) {
        const wrap = el("div", "md-code-wrap");
        wrap.append(el("span", "md-code-lang", block.lang), el("pre", "run-code", block.text));
        view.append(wrap);
      } else {
        view.append(el("pre", "run-code", block.text));
      }
    } else if (block.type === "table") {
      const wrap = el("div", "md-table-wrap");
      const table = el("table", "md-table");
      const thead = el("thead");
      const headRow = el("tr");
      block.header.forEach((cell, col) => {
        const th = inlineView("th", cell);
        if (block.align[col]) th.style.textAlign = block.align[col];
        headRow.append(th);
      });
      thead.append(headRow);
      table.append(thead);
      if (block.rows.length > 0) {
        const tbody = el("tbody");
        for (const row of block.rows) {
          const tr = el("tr");
          row.forEach((cell, col) => {
            const td = inlineView("td", cell);
            if (block.align[col]) td.style.textAlign = block.align[col];
            tr.append(td);
          });
          tbody.append(tr);
        }
        table.append(tbody);
      }
      wrap.append(table);
      view.append(wrap);
    } else if (block.type === "hr") {
      view.append(el("hr", "md-hr"));
    } else if (block.type === "quote") {
      const cls = block.alert ? `md-quote md-alert md-alert-${block.alert}` : "md-quote";
      const bq = el("blockquote", cls);
      if (block.alert) {
        bq.append(el("div", "md-alert-title", ALERT_TITLES[block.alert] ?? block.alert));
      }
      if (block.inline.length > 0) bq.append(inlineView("p", block.inline));
      view.append(bq);
    } else if (block.type === "details") {
      const details = el("details", "md-details");
      if (block.open) details.open = true;
      const summary = inlineView("summary", block.summary);
      summary.className = "md-details-summary";
      const body = el("div", "md-details-body");
      appendBlocks(body, block.blocks);
      details.append(summary, body);
      view.append(details);
    } else if (block.type === "list") {
      const list = el(block.ordered ? "ol" : "ul");
      block.items.forEach((item, idx) => {
        const depth = block.depths?.[idx] ?? 0;
        const indentCls = depth > 0 ? ` md-indent-${depth}` : "";
        const first = item[0];
        const task =
          !block.ordered && first?.type === "text"
            ? first.text.match(/^\[([ xX])\]\s+(.*)$/s)
            : null;
        if (task) {
          const checked = task[1].toLowerCase() === "x";
          const li = el("li", `md-task${checked ? " checked" : ""}${indentCls}`);
          const box = el("span", "md-task-box", checked ? "✓" : "");
          box.setAttribute("aria-hidden", "true");
          const rest = [{ type: "text", text: task[2] }, ...item.slice(1)];
          li.append(box, inlineView("span", rest));
          list.append(li);
        } else {
          const li = inlineView("li", item);
          if (indentCls) li.className = indentCls.trim();
          list.append(li);
        }
      });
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
    if (part.type === "br") {
      node.append(el("br"));
    } else if (part.type === "link") {
      const a = el("a", "md-link", part.text);
      a.href = part.href;
      a.rel = "noopener noreferrer";
      node.append(a);
    } else {
      const wrap = { code: "code", strong: "strong", em: "em", del: "del" }[part.type];
      node.append(wrap ? el(wrap, "", part.text) : part.text);
    }
  }
  return node;
}
