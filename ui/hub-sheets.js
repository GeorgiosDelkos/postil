// Two sheets over the timeline: the repositories it follows, and what happened on GitHub. Each
// is drawn from the state given and calls back for every change. The third is Autopilot's
// (autopilot-sheet.js).

import { iconButton, pill } from "./cockpit-parts.js";
import { el, plainButton } from "./dom.js";
import { plainTitle } from "./line-model.js";
import { actOnSecondClick } from "./second-click.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { formatAge } from "./hub.js";
import { listsAll } from "./hub-model-plans.js";
import { sheetDot, sheetRow } from "./sheet.js";
import { toggleSwitch } from "./settings-controls.js";

// What the end of a repository's row says, `items` being its open ones: more than the count when
// GitHub has more than one read gives.
export function repoSays(repo, items) {
  if (repo.error) return "error";
  if (repo.syncing) return "syncing";
  if (!repo.selected) return "";

  return `${items.length}${cutKinds(repo).length > 0 ? "+" : ""}`;
}

// The kinds of item GitHub has more open ones of in `repo` than are read, in words.
function cutKinds(repo) {
  const kinds = { issue: "issues", pullRequest: "pull requests" };

  return Object.keys(kinds)
    .filter((kind) => !listsAll(repo, kind))
    .map((kind) => kinds[kind]);
}

// Its name is what is read out: the armed one says what the next click does.
function removeButton(repo, mutate) {
  const label = `Remove ${repo.name} from the Hub and Projects (click twice)`;
  const armedLabel = `Click again to remove ${repo.name} from the Hub and Projects`;
  const remove = iconButton("trash", label, null, { key: `repo-remove:${repo.path}` });
  remove.classList.add("hub-repo-remove");
  const setArmed = (armed) => {
    remove.classList.toggle("armed", armed);
    remove.setAttribute("aria-label", armed ? armedLabel : label);
  };
  actOnSecondClick(remove, {
    ...confirmOf.repoUnfollow(repo.path),
    arm: () => setArmed(true),
    disarm: () => setArmed(false),
    act: () => void mutate({ action: "remove", path: repo.path }),
  });

  return remove;
}

function repoRow(repo, { items, openRepo, mutate }) {
  const toggle = toggleSwitch(
    `repo-select:${repo.path}`,
    repo.selected,
    () => void mutate({ action: "select", path: repo.path, selected: !repo.selected }),
    { label: `Show ${repo.name} on the timeline`, disabled: !repo.exists },
  );
  const state = el(
    "span",
    `sheet-row-say num${repo.error ? " tone-fail" : ""}`,
    repoSays(repo, items),
  );
  const cut = repo.selected ? cutKinds(repo) : [];
  const newest = cut.length > 0 ? `Only the newest open ${cut.join(" and ")} are shown` : null;
  const branch = repo.branch || (repo.exists ? "detached" : "missing");

  return sheetRow({
    lead: toggle,
    title: repo.name,
    detail: [repo.error, newest, `${repo.path} (${branch})`].filter(Boolean).join("\n"),
    end: [
      state,
      iconButton("code", `Open ${repo.name} in Code`, () => openRepo(repo.path), {
        disabled: !repo.exists,
      }),
      removeButton(repo, mutate),
    ],
    className: "hub-repo-row",
  });
}

// `repos` are the followed repositories and `recent` the projects opened lately, of which
// those not followed yet are offered.
export function fillRepos(sheet, { repos, recent, items, openRepo, mutate, chooseFolder }) {
  const rows = repos.map((repo) =>
    repoRow(repo, {
      items: items.filter((item) => item.repoPath === repo.path),
      openRepo: (path) => {
        sheet.close();
        openRepo(path);
      },
      mutate,
    }),
  );
  const followed = new Set(repos.map((repo) => repo.path));
  for (const project of recent.filter((p) => p.exists && !followed.has(p.path)).slice(0, 4)) {
    rows.push(
      sheetRow({
        lead: uiIcon("grid"),
        title: project.name,
        detail: project.path,
        end: [
          iconButton("plus", `Follow ${project.name}`, () =>
            mutate({ action: "add", path: project.path }),
          ),
        ],
        className: "hub-recent-row",
      }),
    );
  }

  sheet.body.replaceChildren(...rows);
  if (rows.length === 0) {
    sheet.body.append(el("p", "sheet-none", "No repositories yet"));
  }

  const add = pill("Add repository", chooseFolder, { main: true, key: "repo-add", icon: "plus" });
  add.classList.add("hub-add-repo");
  sheet.foot.replaceChildren(add);
}

// Events the engineer must act on: drawn red. An agent that waits for their answer, whose
// stage was stopped as nobody answered it, or that ran a merge, a push, a GitHub write or a
// destructive command without asking Postil, is one (src/hub/events.rs). A review asked of them
// is not: nothing went wrong.
const ALERTS = new Set([
  "prCiFailed",
  "prConflicting",
  "prChangesRequested",
  "agentWaits",
  "agentStopped",
  "agentUnasked",
]);

// Whether Activity's `event` says something the engineer must act on: its words are drawn
// red. That follows the entry, never its item: "Issue updated" of a P0 item is no alarm (#364).
export function eventIsAlert(event) {
  return ALERTS.has(event.eventKind);
}

// The tone of the dot of Activity's `event`: read, at rest; an alert, failed; else at work.
// It follows the entry alone: a P0 item does not colour its entries' dots (owner, #364).
export function eventDotTone(event) {
  if (event.read) return "rest";

  return eventIsAlert(event) ? "fail" : "work";
}

// The row of one event, which opens its item.
function eventRow(sheet, event, openEvent) {
  // The item in three parts (#362): the title is cut first, then the repository's name,
  // and never the item's number, which tells rows of one repository apart.
  const text = el("span", "sheet-row-text hub-event-item");
  text.append(
    el("span", "hub-event-repo", event.repoName),
    el("span", "hub-event-number", ` #${event.number}`),
    el("span", "hub-event-title", ` · ${plainTitle(event.title)}`),
  );
  text.title = `${event.repoName} #${event.number} · ${plainTitle(event.title)}`;

  // A summary may quote an agent's command at length (#339): it is cut inside the row, so
  // the item and the age stay in sight, and given whole on hover.
  const tone = eventIsAlert(event) ? " tone-fail" : "";
  const say = el("span", `sheet-row-say hub-event-say${tone}`, event.summary);
  say.title = event.summary;

  const row = plainButton(`sheet-row hub-event-row${event.read ? " is-read" : ""}`);
  row.append(
    sheetDot(eventDotTone(event)),
    text,
    say,
    el("span", "sheet-row-say num", formatAge(event.timestamp ?? event.createdAt)),
  );
  row.addEventListener("click", () => {
    sheet.close();
    openEvent(event);
  });

  return row;
}

export function fillEvents(sheet, { events, openEvent, markAllRead }) {
  const unread = events.filter((event) => !event.read);
  const shown = (unread.length > 0 ? unread : events).slice(0, 20);
  const rows = shown.map((event) => eventRow(sheet, event, openEvent));
  if (rows.length === 0) rows.push(el("p", "sheet-none", "Nothing new"));
  sheet.body.replaceChildren(...rows);
  sheet.foot.replaceChildren(
    pill("Mark all read", markAllRead, {
      key: "ev-mark-all",
      disabled: unread.length === 0,
      icon: "check",
    }),
  );
}
