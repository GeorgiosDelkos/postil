// What finished work comes to, for the engineer to judge before it goes on: what its agent says
// of it, and the files it changed.

import { el, errorText, plainButton } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { parsePatch } from "./patch.js";
import { closingText } from "./run-reply.js";
import { banner, prose, section } from "./runs-view-parts.js";

// How many files are listed; the changes view shows them all.
const MAX_FILES = 12;

const STATUS_WORD = { added: "new", deleted: "deleted" };

async function readFiles(from, to) {
  const query = `from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
  try {
    const response = await fetch(`api/run/changes?${query}`);
    if (!response.ok) return { problem: await response.text() };

    const { patch, tooLarge, cutShort } = await response.json();

    return { files: parsePatch(patch, tooLarge), cutShort };
  } catch (error) {
    return { problem: errorText(error) };
  }
}

// `repoRoot()` is the open project's folder, `showChanges(from, to, match)` shows what runs `from`
// to `to` changed (app.js, `showChangesAt`), and `onRead` runs once a list of files was read.
export function workSummary({ repoRoot, showChanges, onRead }) {
  // The files read, `{ files, cutShort }` or `{ problem }`, by `keyOf`; null while they are.
  const reads = new Map();

  // Run ids are a project's own, and `tip`, the last commit of the work, tells a list read before
  // it from what it is now.
  const keyOf = ({ from, to, tip }) => JSON.stringify([repoRoot(), from, to, tip]);

  function filesOf(work) {
    const key = keyOf(work);
    if (!reads.has(key)) {
      reads.set(key, null);
      void readFiles(work.from, work.to).then((read) => {
        reads.set(key, read);
        onRead();
      });
    }

    return reads.get(key);
  }

  function fileRow(file, { from, to }) {
    const row = plainButton("sheet-row work-file");
    row.append(uiIcon("file"), el("span", "sheet-row-text", file.path));
    if (STATUS_WORD[file.status]) row.append(el("span", "sheet-row-say", STATUS_WORD[file.status]));
    row.append(el("span", "changes-stats", `+${file.added} -${file.removed}`));
    row.title = `Show what changed in ${file.path}`;
    row.addEventListener("click", () => showChanges(from, to, ({ path }) => path === file.path));

    return row;
  }

  function filesSection(work) {
    const read = filesOf(work);
    if (!read) return null;
    if (read.problem) {
      const again = plainButton("pill", "Try again");
      again.addEventListener("click", () => {
        reads.delete(keyOf(work));
        onRead();
      });

      return section("Changed files", banner(read.problem), again);
    }

    if (read.files.length === 0) return null;

    const card = el("div", "work-prose-card work-files");
    card.append(...read.files.slice(0, MAX_FILES).map((file) => fileRow(file, work)));
    const left = read.files.length - MAX_FILES;
    if (left > 0 || read.cutShort) {
      const rest = plainButton("sheet-row work-file");
      const says = left > 0 && !read.cutShort ? `${left} more` : "More files";
      rest.append(uiIcon("diff"), el("span", "sheet-row-text", says));
      rest.addEventListener("click", () => showChanges(work.from, work.to));
      card.append(rest);
    }

    return section("Changed files", card);
  }

  return {
    // What tells one draw of `work` from another, for a digest.
    drawnKey: (work) => {
      const read = reads.get(keyOf(work));

      return [keyOf(work), Boolean(read)];
    },
    // The sections on `work`: `{ run, pullText, from, to, tip }`, `run` the one that did it, null
    // until it is read, `pullText` the title and text its pull request is opened with, if its
    // agents wrote them, and `from` and `to` the runs whose changes it is.
    sectionsOf(work) {
      const { run, pullText } = work;
      const text = pullText ? `**${pullText.title}**\n\n${pullText.body}` : run && closingText(run);
      const said = text ? prose(text, "work-prose-card hub-prose") : null;

      return [said && section("Summary", said), filesSection(work)].filter(Boolean);
    },
  };
}
