// The line above the code: the commits that touched the open file as beads along it, oldest at
// the left and now at the right, and at its end what is not committed yet. A bead says who and
// when as its hover text, and shows what it changed.

import { el } from "./dom.js";
import { formatAge } from "./hub.js";

// The room between two beads' centres, in px: a bead's 8 and as much around it.
const GAP = 20;

// Where beads at `times` (any unit, oldest first) stand along `width` px up to `now`: by their
// time, none nearer than `gap` to the next or to the end. The oldest are left out where they do
// not all fit. Pure, for `node --test`: an x for each bead kept, the last ones.
export function beadPlaces(times, now, width, gap = GAP) {
  const room = Math.floor(width / gap);
  if (room < 1 || times.length === 0) return [];

  const kept = times.slice(-room);
  const span = Math.max(1, now - kept[0]);
  const places = kept.map((time) => ((time - kept[0]) / span) * width);
  let most = width - gap;
  for (let index = places.length - 1; index >= 0; index -= 1) {
    places[index] = Math.min(places[index], most);
    most = places[index] - gap;
  }

  let least = 0;

  return places.map((place) => {
    const at = Math.max(place, least);
    least = at + gap;
    return Math.round(at);
  });
}

// Draws in `hostEl`. `openCommit(path, commit)` shows what one commit changed in the file, and
// `openUncommitted(path)` what is not committed; `isChanged(path)` says whether anything is.
// `onError(text)` is told why the commits could not be read.
export function fileHistory({ hostEl, openCommit, openUncommitted, isChanged, onError }) {
  let path = null;
  let commits = [];
  let asked = 0;
  let drawn = null;

  // Reads the commits of the file at `next`, and again for the one shown: a commit may have
  // been made since.
  async function show(next) {
    if (next !== path) {
      path = next;
      commits = [];
      draw();
    }

    const mine = ++asked;
    if (!path) return;

    try {
      const response = await fetch(`api/file/commits?path=${encodeURIComponent(path)}`);
      if (!response.ok) throw new Error(await response.text());

      const reply = await response.json();
      if (mine !== asked) return;

      commits = reply.commits.toReversed();
      draw();
    } catch (error) {
      if (mine !== asked) return;

      commits = [];
      draw();
      onError(`The file's commits: ${error?.message ?? error}`);
    }
  }

  function bead(tone, title, x, run) {
    const button = el("button", `file-bead tone-${tone}`);
    button.type = "button";
    button.title = title;
    button.setAttribute("aria-label", title.replace("\n", ", "));
    button.style.left = `${x}px`;
    button.addEventListener("click", run);

    return button;
  }

  function draw() {
    const width = hostEl.clientWidth;
    const changed = Boolean(path) && isChanged(path);
    const now = Date.now();
    const key = JSON.stringify([path, commits, changed, width, Math.floor(now / 60_000)]);
    if (key === drawn) return;

    drawn = key;
    const shown = path;
    const places = beadPlaces(
      commits.map((commit) => Date.parse(commit.at)),
      now,
      width,
    );
    const kept = commits.slice(commits.length - places.length);
    const beads = kept.map((commit, index) =>
      bead(
        "done",
        `${commit.subject}\n${commit.author} · ${formatAge(commit.at, now)}`,
        places[index],
        () => openCommit(shown, commit),
      ),
    );
    if (changed) {
      beads.push(bead("you", "Not committed yet", width, () => openUncommitted(shown)));
    }

    hostEl.classList.toggle("is-empty", beads.length === 0);
    hostEl.replaceChildren(...beads);
  }

  new ResizeObserver(draw).observe(hostEl);

  return { show };
}
