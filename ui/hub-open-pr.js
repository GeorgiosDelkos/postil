// The Open PR stage of an issue whose work was done in a repository that is not open: what its
// pull request would hold, to read first, and what opens it there, the open project left as it is.

import { hero, mainPill, pill } from "./cockpit-parts.js";
import { countText, el, errorText } from "./dom.js";
import {
  diffLine,
  drawLines,
  FILE_LINES,
  fileHead,
  FILES_SHOWN,
  foldsInSight,
  hiddenFlag,
  OPEN_LINES,
  sizeText,
} from "./file-diff.js";
import { filesLabel, repoRoute } from "./hub.js";
import { fetchJson, postText } from "./hub-load.js";
import { fillMarkdown } from "./markdown-view.js";
import { movedSays, parsePatch } from "./patch.js";
import { autopilotAsksWhy } from "./runs-overview.js";
import { uiIcon } from "./ui-icons.js";

// How often, and for how long at most, the thread is read while its pull request is being opened.
const POLL_MS = 400;
const FOLLOW_MS = 120_000;
// The works kept, the last read first to stay.
const WORKS_KEPT = 12;

// `load` reads the Hub again, and `render` draws the page.
export function pullOpening({ load, render }) {
  // By repository and thread, the work read there: `version`, how far its pipeline had got then,
  // and `reads`, how many times; `held`, what the pull request would hold, or `error`, why it
  // could not be read; whether it `isOpening`, `isOpened`, until the Hub's list says so too, or
  // why that `failed`; and `sections`, what is drawn of `held`.
  const works = new Map();

  function workOf({ repoPath }, pipe) {
    const key = `${repoPath}\n${pipe.id}`;
    if (!works.has(key)) {
      works.set(key, { version: null, reads: 0, held: null, error: null, failed: null });
      if (works.size > WORKS_KEPT) works.delete(works.keys().next().value);
    }

    const work = works.get(key);
    const version = JSON.stringify([pipe.activeRunId, pipe.stages, pipe.historyRunIds]);
    if (work.version !== version && !work.isOpening) {
      Object.assign(work, { version, error: null, failed: null, isOpened: false });
      void read(repoPath, pipe.id, work);
    }

    return work;
  }

  // Reads the work of thread `id` into `work`; what was read before shows until then.
  async function read(repoPath, id, work) {
    const { version } = work;
    const got = { held: null, error: null, sections: null };
    try {
      const route = `api/thread/pr/preview?id=${encodeURIComponent(id)}`;
      const { title, body, tip, patch, tooLarge, cutShort } = await fetchJson(
        repoRoute(route, repoPath),
      );
      got.held = { title, body, tip, files: parsePatch(patch, tooLarge), cutShort };
    } catch (error) {
      got.error = errorText(error);
    }
    // The work went on meanwhile: the read begun then says more.
    if (work.version !== version) return;

    Object.assign(work, got, { reads: work.reads + 1 });
    render();
  }

  // Opens the pull request of thread `id` with the text and at the commit that were read, and no
  // other.
  async function open(repoPath, id, work) {
    if (work.isOpening) return;

    Object.assign(work, { isOpening: true, failed: null });
    render();
    try {
      const { title, body, tip } = work.held;
      await postText(repoRoute("api/thread/pr", repoPath), {
        thread: id,
        read: { title, body, tip },
      });
      work.failed = await followOpening(repoPath, id);
    } catch (error) {
      work.failed = errorText(error);
    }

    if (work.failed === null) {
      work.isOpened = true;
      await load({ background: true });
    } else {
      // What refused it may be work that went on: what is shown is then what there is now.
      void read(repoPath, id, work);
    }

    work.isOpening = false;
    render();
  }

  // Reads thread `id` until its pull request is open, null, or was not opened, why.
  async function followOpening(repoPath, id) {
    const route = repoRoute(`api/thread?id=${encodeURIComponent(id)}`, repoPath);
    const deadline = Date.now() + FOLLOW_MS;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
      const record = await fetchJson(route).catch(() => null);
      if (!record) continue;

      const { pullRequest, pullRequestWork: under } = record;
      if (pullRequest) return null;
      if (under?.kind === "failed") return under.error;
      if (!under) return "GitHub was not reached: try again.";
    }

    return "It takes long: see on GitHub whether it was opened.";
  }

  function textSection({ title, body }) {
    const section = el("section", "brief-about");
    const head = el("header", "brief-section-head");
    head.append(uiIcon("prDraft"), el("strong", "", title));
    const text = el("div", "hub-insp-desc hub-prose");
    fillMarkdown(text, body, { files: false });
    section.append(head, text);

    return section;
  }

  function fileRow(file, isOpen) {
    const row = el("details", "brief-file");
    row.dataset.path = file.path;
    const head = fileHead(file);
    foldsInSight(row, head);
    head.append(
      ...hiddenFlag(file),
      el("span"),
      sizeText(file.added, file.removed),
      uiIcon("chevronDown", "brief-chevron"),
    );
    row.append(head);

    let isDrawn = false;
    const draw = () => {
      if (isDrawn || !row.open) return;

      isDrawn = true;
      const moved = movedSays(file);
      if (moved) row.append(el("div", "brief-says", moved));
      const box = el("div", "brief-diff");
      row.append(box);
      drawLines(box, file, {
        most: FILE_LINES,
        rowsOf: (entry, lang) => [diffLine(entry, lang)],
      });
    };
    row.addEventListener("toggle", draw);
    row.open = isOpen;
    draw();

    return row;
  }

  function changesSection({ files, cutShort }) {
    const sum = (key) => files.reduce((all, file) => all + file[key], 0);
    const [added, removed] = [sum("added"), sum("removed")];
    const section = el("section", "brief-changes");
    const head = el("header", "brief-section-head");
    head.append(
      uiIcon("diff"),
      el("strong", "", "Changes"),
      el("span", "brief-quiet", filesLabel(files.length)),
      sizeText(added, removed),
    );
    const isShort = added + removed <= OPEN_LINES;
    section.append(head, ...files.slice(0, FILES_SHOWN).map((file) => fileRow(file, isShort)));
    const more = files.length - FILES_SHOWN;
    if (more > 0 || cutShort) {
      const says = more > 0 && !cutShort ? countText(more, "more file") : "More files";
      section.append(el("div", "brief-says", `${says}: switch to the repository to see them`));
    }

    return section;
  }

  // What the page shows and can do, `{ nodes, acts }`, of the work of `pipe`, the pipeline of item
  // `selected`; `switchRepo` goes to it in its repository.
  function openPrThere(selected, pipe, switchRepo) {
    const { repoPath, repoName } = selected;
    const work = workOf(selected, pipe);
    const { held, error, failed, isOpening, isOpened } = work;
    const isBusy = isOpening || isOpened;
    const asks = autopilotAsksWhy(pipe);
    const head = hero({
      icon: "pr",
      tone: isBusy ? "work" : asks ? "you" : "rest",
      title: isBusy
        ? `Opening a draft in ${repoName}…`
        : asks
          ? "Autopilot stopped to ask you"
          : `${error ? "Not ready" : "Ready"} for a pull request in ${repoName}`,
      sub: asks && !isBusy ? `${asks[0].toUpperCase()}${asks.slice(1)}.` : null,
      busy: isBusy,
    });
    const banner = (text) => el("div", "hub-banner tone-error", text);
    const goThere = (isMain) =>
      isMain
        ? mainPill(`Switch to ${repoName}`, "arrowRight", switchRepo)
        : pill(`Switch to ${repoName}`, switchRepo, { icon: "arrowRight" });
    if (error) {
      const again = pill("Try again", () => void read(repoPath, pipe.id, work), {
        icon: "refresh",
        key: "open-pr-read",
      });

      return { nodes: [head, banner(error)], acts: [again, goThere(true)] };
    }

    if (held) work.sections ??= [textSection(held), changesSection(held)];

    const opens = mainPill(
      `Open PR in ${repoName}`,
      "pr",
      () => void open(repoPath, pipe.id, work),
      "code",
    );
    opens.disabled = !held || isBusy;
    opens.title = `Push its branch to GitHub and open a draft pull request in ${repoName}`;
    const reading = el("p", "hub-insp-hint", "Reading the changes…");

    return {
      nodes: [head, ...(failed ? [banner(failed)] : []), ...(held ? work.sections : [reading])],
      acts: [goThere(false), opens],
    };
  }

  // What the page says of the work of `pipe` of item `selected`, for the redraw check.
  function openPrSays({ repoPath }, pipe) {
    const work = works.get(`${repoPath}\n${pipe?.id}`);

    return work && [work.reads, work.version, work.failed, work.isOpening, work.isOpened];
  }

  return { openPrThere, openPrSays };
}
