// The sheets over the timeline: the repositories it follows, what Autopilot did, and what
// happened on GitHub. Each is drawn from the state given and calls back for every change.

import { actOnSecondClick, el, uiIcon } from "./dom.js";
import { formatAge } from "./hub.js";
import { sheetRow } from "./sheet.js";
import { toggleSwitch } from "./settings-controls.js";

function iconButton(icon, label, run, { key = null, disabled = false } = {}) {
  const button = el("button", "icon-button");
  button.type = "button";
  button.title = label;
  button.setAttribute("aria-label", label);
  button.disabled = disabled;
  if (key) button.dataset.focusKey = key;
  button.append(uiIcon(icon));
  button.addEventListener("click", run);
  return button;
}

function pill(label, run, { main = false, key = null, disabled = false, icon = null } = {}) {
  const button = el("button", `pill${main ? " is-main" : ""}`);
  button.type = "button";
  if (icon) button.append(uiIcon(icon));
  button.append(el("span", "", label));
  button.disabled = disabled;
  if (key) button.dataset.focusKey = key;
  button.addEventListener("click", run);
  return button;
}

const dot = (tone) => el("span", `sheet-dot tone-${tone}`);

function repoRow(repo, { count, openRepo, mutate }) {
  const toggle = toggleSwitch(
    `repo-select:${repo.path}`,
    repo.selected,
    () => void mutate({ action: "select", path: repo.path, selected: !repo.selected }),
    { label: `Show ${repo.name} on the timeline`, disabled: !repo.exists },
  );
  const remove = iconButton("trash", `Stop following ${repo.name} (click twice)`, () => {}, {
    key: `repo-remove:${repo.path}`,
  });
  remove.classList.add("hub-repo-remove");
  actOnSecondClick(remove, {
    arm: () => remove.classList.add("armed"),
    disarm: () => remove.classList.remove("armed"),
    act: () => void mutate({ action: "remove", path: repo.path }),
  });
  const say = repo.error ? "error" : repo.syncing ? "syncing" : repo.selected ? String(count) : "";
  const state = el("span", `sheet-row-say num${repo.error ? " tone-fail" : ""}`, say);
  const branch = repo.branch || (repo.exists ? "detached" : "missing");
  return sheetRow({
    lead: toggle,
    title: repo.name,
    detail: [repo.error, `${repo.path} (${branch})`].filter(Boolean).join("\n"),
    end: [
      state,
      iconButton("code", `Open ${repo.name} in Code`, () => openRepo(repo.path), {
        disabled: !repo.exists,
      }),
      remove,
    ],
    className: "hub-repo-row",
  });
}

// `repos` are the followed repositories and `recent` the projects opened lately, of which
// those not followed yet are offered.
export function fillRepos(sheet, { repos, recent, items, openRepo, mutate, chooseFolder }) {
  const rows = repos.map((repo) =>
    repoRow(repo, {
      count: items.filter((item) => item.repoPath === repo.path).length,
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

// `ap` is `api/autopilot`'s state, or null before it is read.
export function fillAutopilot(sheet, { ap, busy, change, openRules }) {
  sheet.heading.textContent = !ap
    ? "Autopilot"
    : !ap.enabled
      ? "Autopilot is off"
      : ap.paused
        ? "Autopilot is paused"
        : "Autopilot is on";
  const entries = (ap?.entries ?? []).slice(0, 12).map((entry) => {
    const outcome = entry.outcome || "event";
    const item = [entry.repoName, entry.number ? `#${entry.number}` : ""].filter(Boolean).join(" ");
    const title = [item, entry.title].filter(Boolean).join(" · ") || entry.rule || outcome;
    const warns = /defer|skip|fail|block|error/i.test(outcome);
    return sheetRow({
      lead: dot(warns ? "you" : "work"),
      title,
      detail: [outcome, entry.detail].filter(Boolean).join(" · "),
      end: [
        el("span", `sheet-row-say${warns ? " tone-you" : ""}`, outcome),
        el("span", "sheet-row-say num", formatAge(entry.timestamp ?? "")),
      ],
      className: "hub-ap-entry",
    });
  });
  if (entries.length === 0) {
    entries.push(el("p", "sheet-none", ap ? "Nothing done yet" : "Reading…"));
  }
  sheet.body.replaceChildren(...entries);
  const actions = [pill("Rules", openRules, { key: "ap-rules", icon: "sliders" })];
  if (ap?.enabled) {
    actions.push(
      pill("Turn off", () => change({ enabled: false, paused: false }), {
        key: "ap-off",
        disabled: busy,
      }),
      pill(ap.paused ? "Resume" : "Pause", () => change({ paused: !ap.paused }), {
        main: true,
        key: "ap-pause",
        disabled: busy,
      }),
    );
  } else if (ap) {
    actions.push(
      pill("Turn on", () => change({ enabled: true, paused: false }), {
        main: true,
        key: "ap-on",
        disabled: busy,
      }),
    );
  }
  sheet.foot.replaceChildren(...actions);
}

const ALERTS = new Set(["prCiFailed", "prConflicting", "prChangesRequested"]);

export function fillEvents(sheet, { events, openEvent, markAllRead }) {
  const unread = events.filter((event) => !event.read);
  const shown = (unread.length > 0 ? unread : events).slice(0, 20);
  const rows = shown.map((event) => {
    const row = el("button", `sheet-row hub-event-row${event.read ? " is-read" : ""}`);
    row.type = "button";
    const alert = ALERTS.has(event.eventKind) || event.priority === "P0";
    const title = `${event.repoName} #${event.number} · ${event.title}`;
    const text = el("span", "sheet-row-text", title);
    text.title = title;
    row.append(
      dot(event.read ? "rest" : alert ? "fail" : "work"),
      text,
      el("span", `sheet-row-say${alert ? " tone-fail" : ""}`, event.summary),
      el("span", "sheet-row-say num", formatAge(event.timestamp ?? event.createdAt)),
    );
    row.addEventListener("click", () => {
      sheet.close();
      openEvent(event);
    });
    return row;
  });
  if (rows.length === 0) rows.push(el("p", "sheet-none", "Nothing new"));
  sheet.body.replaceChildren(...rows);
  const read = pill("Mark all read", markAllRead, {
    key: "ev-mark-all",
    disabled: unread.length === 0,
    icon: "check",
  });
  sheet.foot.replaceChildren(read);
}
