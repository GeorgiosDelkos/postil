// What a note's run did with it, as the Work view's page of the note shows it (notes-panel.js).

import { iconButton } from "./cockpit-parts.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import { hasBeforeSnapshot, isAsk, statusLine, statusWord, toolMark } from "./run.js";
import { agentSaid, replyShown } from "./run-reply.js";
import { changedFiles, fileStats, noteHistory } from "./status.js";

// How many of a run's last steps on a note are shown.
const MAX_STEPS = 10;

// What the page shows of `run` for `note`, as plain data.
export function runShownFor(note, run) {
  const said = agentSaid(run, note.id);

  return {
    said,
    reply: !said && isAsk(note) ? replyShown(run).trim() : "",
    stats: fileStats(note, run),
    filesChanged: changedFiles(note, run),
    history: noteHistory(note, run).slice(-MAX_STEPS),
    snapshot: hasBeforeSnapshot(run),
  };
}

// The section of `run` on the page of `note`, drawn from `shown` (`runShownFor`), as
// `{ section, stream }`: `stream(reply)` draws an ask's answer as it grows, and is null when no
// answer is shown. `statusKind` is the note's status (status.js), for its icon.
export function runSection(
  note,
  run,
  shown,
  { statusKind, selectRunNode, showChanges, openFileAtLine },
) {
  const { said, reply, stats, filesChanged, history, snapshot } = shown;
  const section = el("section", "runs-detail-section runs-turn-section");
  section.dataset.read = run.id;
  const info = el("div", "runs-detail-title-group");
  info.append(
    statusIcon(statusKind),
    el("span", "runs-card-agent", run.agent),
    el("span", `run-entry-status tone-${statusLine(run).tone}`, statusWord(run)),
  );
  const buttons = el("div", "runs-detail-actions");
  buttons.append(
    iconButton("terminal", `Open run ${run.id}`, () => selectRunNode(run.id), {
      key: `note-run:${note.id}`,
    }),
  );
  if (snapshot) {
    const walk = () => showChanges(run.id, run.id);
    buttons.append(iconButton("diff", "Changes", walk, { key: `note-diff:${note.id}` }));
  }

  const head = el("div", "reviews-section-bar");
  head.append(info, buttons);
  section.append(head);

  let stream = null;
  if (said) {
    const card = el("div", "work-prose-card hub-prose runs-followup-prompt");
    fillMarkdown(card, said);
    section.append(card);
  } else if (reply) {
    const prose = el("div", "work-prose-card hub-prose run-message");
    fillMarkdown(prose, reply);
    section.append(prose);
    stream = (now) => {
      if (prose.isConnected) fillMarkdown(prose, now);
    };
  }

  if (stats) {
    section.append(el("div", "meta", `Changes on target: +${stats.added} −${stats.removed}`));
  }

  if (filesChanged.length > 0) section.append(filesRow(filesChanged, openFileAtLine));
  if (history.length > 0) section.append(stepsList(history));

  return { section, stream };
}

function filesRow(files, openFileAtLine) {
  const row = el("div", "runs-notes-row");
  for (const { path, added, removed } of files) {
    const chip = plainButton("runs-note-chip");
    chip.append(el("span", "", path), el("span", "meta", `+${added} −${removed}`));
    chip.addEventListener("click", () => openFileAtLine(path, null));
    row.append(chip);
  }

  return row;
}

function stepsList(steps) {
  const list = el("div", "runs-tool-list");
  list.dataset.read = "steps";
  for (const step of steps) {
    const row = el("div", "runs-check-row");
    if (step.kind === "tool") {
      row.append(
        el("span", `tool-state ${step.state}`, toolMark(step)),
        el("span", "runs-tool-verb", step.verb),
        el("span", "runs-tool-target", step.target),
      );
    } else {
      row.append(
        statusIcon(step.status === "completed" ? "resolved" : "pending"),
        el("span", "", step.text),
      );
    }

    list.append(row);
  }

  return list;
}
