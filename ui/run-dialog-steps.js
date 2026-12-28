// The steps of the run dialog (run-dialog.js): a turn's checks, its steps as cards, and one step
// whole.

import { diffView } from "./dialog-parts.js";
import { markdownStream, markdownView } from "./markdown-view.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { foldRun } from "./run-fold.js";
import { CHECK_WORDS, evidence } from "./run-checks.js";
import { isLive, onFile, stepKey, toolRow } from "./run.js";
import { reportOf } from "./run-reply.js";
import { detailNav, notice, openingCard, section } from "./run-dialog-parts.js";

const capital = (word) => word.charAt(0).toUpperCase() + word.slice(1);

// `stream(write)` keeps `write` to run while what is drawn stays, to go on with streamed text.
export function stepViews({
  store,
  openDetail,
  moveStep,
  detailHeader,
  leaveFor,
  openFile,
  stream,
}) {
  // A turn's Checks (docs/review-assist.md, "Evidence on the run"): each check its report
  // claims, with what the log shows, then every other command it ran, each row opening the
  // step that ran it. Each turn has its own (owner, 2026-11-25). Null for a turn that logged
  // neither a report nor a command.
  // `labelled`: the section names its turn, as one of several.
  function checksSection(turn, labelled = false) {
    const report = reportOf(turn);
    const rows = evidence(report?.report ?? null, foldRun(turn.entries).items);
    const of = labelled ? ` · ${turn.id}` : "";
    if (!report && rows.length === 0) return null;
    if (rows.length === 0) return section(`Checks${of}`, el("div", "muted", "No command was run."));

    const cards = el("div", "run-cards");
    for (const row of rows) cards.append(checkCard(turn, row));
    const claimed = rows.filter((row) => row.claim !== null).length;

    return section(claimed ? `Checks${of} · ${claimed}` : `Commands${of}`, cards);
  }

  // One row of a turn's Checks: the command, and its state as the log has it.
  function checkCard(turn, { command, claim, state, item }) {
    // Stale is a pass the author also calls passed: only a claim of another result disagrees.
    const agrees = claim === null || claim === state || (claim === "passed" && state === "stale");
    const said = agrees ? "" : ` · the author says ${claim}`;
    const word = state === "unfinished" && isLive(turn) ? "running" : CHECK_WORDS[state];
    const text = el("code", "run-card-text tool-target", command);
    // The row cuts a long command short.
    text.title = command;
    const parts = [
      el("span", "tool-verb", claim === null ? "ran" : "check"),
      text,
      el("span", `tool-state ${state}`, `${word}${said}`),
    ];
    if (!item) {
      const row = el("div", "run-card step run-check");
      row.append(...parts);

      return row;
    }

    return openingCard("run-card step run-check", parts, () =>
      openDetail({ kind: "step", id: turn.id, key: stepKey(item) }),
    );
  }

  // The cards of `steps`, some of `stepsOf(view)`, each opening its step. `labelled`: the
  // section names its turn, as one of several.
  function stepsSection(view, steps, labelled = false) {
    const cards = el("div", "run-cards");
    for (const step of steps) {
      const open = () => openDetail({ kind: "step", id: view.id, key: step.key });
      cards.append(stepCard(view, step, open));
    }
    return section(`Steps${labelled ? ` · ${view.id}` : ""} · ${steps.length}`, cards);
  }

  // A step's card: what it did and how it went, in one line. `step` is one of `stepsOf(view)`.
  function stepCard(view, { item, index }, open) {
    const card = (...parts) => openingCard("run-card step", parts, open);
    switch (item.type) {
      case "tool": {
        const row = toolRow(item, isLive(view));
        const tone = row.state === "failed" || row.state === "unfinished" ? ` ${row.state}` : "";
        const state = row.running
          ? statusIcon("working")
          : el("span", `tool-state${tone}`, row.state);
        const node = card(
          el("span", "tool-verb", row.verb),
          el("span", "run-card-text tool-target", row.target),
          state,
        );
        node.title = item.title;

        return node;
      }
      case "thought": {
        // Slice before collapsing whitespace: the card is single-line ellipsized, so scanning a
        // multi-kilobyte thought on every streamed chunk is wasted work.
        const words = (thought) => thought.text.slice(0, 256).trim().replace(/\s+/g, " ");
        const preview = el("span", "run-card-text run-thought-preview", words(item));
        // The thought streams: its words change in place, and the card stays the same node.
        stream(() => {
          const now = foldRun((store.byId(view.id) ?? view).entries).items[index];
          if (now?.type === "thought") {
            const next = words(now);
            if (preview.textContent !== next) preview.textContent = next;
          }
        });

        return card(el("span", "tool-verb", "think"), preview);
      }
      case "permission": {
        const chosen = chosenOption(item);
        // "allow" when it was allowed, by Postil or by hand; "ask" when rejected or closed.
        const verb = chosen?.kind?.startsWith("allow") ? "allow" : "ask";
        return card(
          el("span", "tool-verb", verb),
          el("span", "run-card-text", item.title),
          el("span", "tool-state", chosen ? chosen.name : "cancelled"),
        );
      }
      case "question":
        return card(
          el("span", "tool-verb", "ask"),
          el("span", "run-card-text", item.message),
          el("span", "tool-state", questionState(item)),
        );
      case "error":
        return el("div", "run-error", item.text);
      default:
        return notice(item.text);
    }
  }

  // The line over step `index` of the `count` of run `view`, with the ways to the ones beside it.
  function stepNav(view, index, count) {
    const beside = (mark, label, by, off) => {
      const button = plainButton("button", mark);
      button.setAttribute("aria-label", label);
      button.disabled = off;
      button.addEventListener("click", () => moveStep(by));

      return button;
    };
    const nav = detailNav(
      view.id,
      () => openDetail({ kind: "run", id: view.id }),
      `Step ${index + 1} of ${count} · ← → to move`,
      beside("‹", "The step before", -1, index === 0),
      beside("›", "The step after", 1, index === count - 1),
    );
    nav.firstChild.setAttribute("aria-label", `Back to ${view.id}`);

    return nav;
  }

  function stepDetail(view, item, index, count, itemIndex) {
    const body = el("div", "note-dialog-body");
    body.append(stepNav(view, index, count));

    if (item.type === "thought") {
      const text = markdownView(item.text, "md-soft");
      stream(
        markdownStream(text, item.text, () => {
          const now = foldRun((store.byId(view.id) ?? view).entries).items[itemIndex];
          return now?.type === "thought" ? now.text : null;
        }),
      );
      body.append(text);

      return [detailHeader(null, "Thinking", view.id), body];
    }

    if (item.type === "permission") {
      const chosen = chosenOption(item);
      body.append(el("div", "run-detail-text", `Answered: ${chosen ? chosen.name : "cancelled"}`));

      return [detailHeader(null, item.title, view.id), body];
    }

    if (item.type === "question") {
      body.append(markdownView(item.message));
      const content = item.answer?.content;
      const answered = content ? Object.entries(content) : [];
      if (answered.length) {
        const list = el("dl", "question-answers");
        for (const [key, value] of answered) {
          list.append(
            el("dt", "", key),
            el("dd", "", Array.isArray(value) ? value.join(", ") : String(value)),
          );
        }
        body.append(section("Your answer", list));
      } else body.append(el("div", "run-detail-text muted", questionState(item)));

      return [detailHeader(null, "Question", `${view.id} · ${questionState(item)}`), body];
    }

    // A failure or a notice is a step too (`stepsOf`), which ← and → reach from the step
    // beside it though its card opens nothing: it is no tool call, and has only its text.
    if (item.type !== "tool") {
      const failed = item.type === "error";
      body.append(failed ? el("div", "run-error", item.text) : notice(item.text));

      return [detailHeader(null, failed ? "Failed" : "Notice", view.id), body];
    }

    const row = toolRow(item, isLive(view));
    const kind = row.state === "failed" ? "failed" : row.running ? "working" : "addressed";
    const actions = [];
    const path = item.places[0]?.path ?? item.output.find((part) => part.type === "diff")?.path;
    if (path) {
      const show = plainButton("button", "Open file");
      show.addEventListener("click", () => leaveFor(() => openFile(path)));
      actions.push(show);
    }

    // A command's title is the command; a file tool's only repeats the header.
    if (!onFile(item)) body.append(el("pre", "run-detail-command", item.title));
    for (const part of item.output) {
      if (part.type === "diff") body.append(section(part.path, diffView(part)));
      else body.append(el("pre", "tool-output", part.text));
    }

    if (item.output.length === 0) {
      body.append(el("div", "run-detail-text muted", row.running ? "Under way…" : "No output."));
    }

    return [
      detailHeader(statusIcon(kind), `${capital(row.verb)} ${row.target}`, row.state, actions),
      body,
    ];
  }

  return { checksSection, stepsSection, stepDetail };
}

// The option a permission request was answered with, if any.
const chosenOption = (item) => item.options.find((option) => option.id === item.answer);

// How a closed question ended: answered, skipped, or closed with no answer.
function questionState(item) {
  if (item.answer === null) return "closed";
  return item.answer?.content ? "answered" : "skipped";
}
