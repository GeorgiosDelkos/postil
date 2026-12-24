// The issues the Hub has agents write (src/site/issue_routes.rs): the sheet one is asked for in,
// following each until GitHub has it, and its lane on the timeline.

import { fetchJson } from "./hub-load.js";
import { plainTitle } from "./line-model.js";
import { openNewSheet } from "./new-sheet.js";

export function issueWriting({
  ui,
  issueDialogEl,
  selectedItem,
  newPlan,
  render,
  setHub,
  syncPoll,
  onNotice,
  onError,
}) {
  // `typed` is what the new plan's sheet held, when the engineer changed their mind there.
  // Without it the sheet holds what an issue that was not opened was written from, once.
  function openCreateIssueDialog(given = null) {
    const dialog = issueDialogEl;
    if (!dialog) return;

    const repos = (ui.data?.repos ?? []).filter((r) => r.exists);
    if (repos.length === 0) return;

    const typed = given ?? ui.unwritten ?? {};
    if (!given) ui.unwritten = null;

    const currentSelected = selectedItem();
    const defaultRepo =
      repos.find((r) => r.path === typed.repo)?.path ||
      (currentSelected?.repoPath && repos.find((r) => r.path === currentSelected.repoPath)?.path) ||
      repos.find((r) => r.selected)?.path ||
      repos[0].path;

    openNewSheet({
      dialog,
      kind: "issue",
      repos,
      ...typed,
      repo: defaultRepo,
      switchKind: newPlan,
      create: ({ repo, body, labels }) => writeIssue({ repo, context: body, labels }),
    });
  }

  // ---- A new issue, written by an agent (src/site/issue_routes.rs) --------------------------
  //
  // What the engineer said goes to an agent that reads the code and writes the title and the
  // text; Postil opens the issue from its reply. Meanwhile it has a lane among what is worked
  // on, and what was said is kept: a failure opens the sheet again with it.

  // Starts one, and resolves once its run is started: the rest goes on behind.
  async function writeIssue({ repo, context, labels = [] }) {
    const said = context.trim();
    const { id } = await fetchJson("api/hub/issues", {
      method: "POST",
      body: JSON.stringify({ repo, context: said, labels }),
    });
    ui.writing.set(id, { id, repo, context: said, labels, activity: "", since: Date.now() / 1000 });
    render();
    void followIssue(id);
  }

  // The issues on their way that this page does not follow: those asked for before it was
  // loaded, which would otherwise open with nothing saying so.
  async function resumeIssues() {
    let drafts;
    try {
      ({ drafts } = await fetchJson("api/hub/issues/drafts"));
    } catch {
      return;
    }

    for (const draft of drafts ?? []) {
      if (ui.writing.has(draft.id)) continue;
      ui.writing.set(draft.id, {
        id: draft.id,
        repo: draft.repo,
        context: draft.said,
        labels: [],
        activity: "",
        since: draft.since,
      });
      void followIssue(draft.id);
    }

    if (ui.shown && !ui.selectedId) render();
  }

  // Stops or forgets an issue on the server; the reply says whether `gh` is opening it already.
  const forgetIssue = (id) =>
    fetchJson("api/hub/issues/draft/stop", { method: "POST", body: JSON.stringify({ id }) });

  // The lane's button: the run is stopped and nothing is opened, unless GitHub already has it.
  async function stopIssue(id) {
    const writing = ui.writing.get(id);
    if (!writing) return;

    try {
      const { opening } = await forgetIssue(id);
      if (opening) {
        onNotice?.("The issue is written and is being opened on GitHub.");

        return;
      }
    } catch (error) {
      onError(String(error?.message ?? error));

      return;
    }

    ui.writing.delete(id);
    ui.unwritten = { repo: writing.repo, body: writing.context, labels: writing.labels };
    render();
    onNotice?.("Stopped. No issue was opened; what you wrote is kept for the next one.");
  }

  const ISSUE_POLL_MS = 1200;

  async function followIssue(id) {
    const writing = ui.writing.get(id);
    let misses = 0;
    while (ui.writing.has(id)) {
      await new Promise((resolve) => setTimeout(resolve, ISSUE_POLL_MS));
      let reply;
      try {
        reply = await fetchJson(`api/hub/issues/draft?id=${encodeURIComponent(id)}`);
        misses = 0;
      } catch (error) {
        // One answer lost is not the end; the server no longer knowing it is.
        misses += 1;
        if (misses < 3) continue;
        reply = { state: "failed", error: String(error?.message ?? error) };
      }

      // Stopped from its lane while this was asked.
      if (!ui.writing.has(id)) return;

      if (reply.state === "writing") {
        if (writing.activity !== reply.activity) {
          writing.activity = reply.activity ?? "";
          if (ui.shown && !ui.selectedId) render();
        }
        continue;
      }

      ui.writing.delete(id);

      // The end was seen: the server may forget it. Until then it tells it again.
      forgetIssue(id).catch(() => {});
      if (reply.state === "done") {
        ++ui.loadSeq;
        setHub(reply.hub);
        ui.lastAutoSyncMs = Date.now();
        syncPoll();
        render();
        const opened = `Opened issue #${reply.item.number}: ${reply.item.title}`;
        onNotice?.(reply.unlabelled ? `${opened} (GitHub refused its labels)` : opened);
      } else {
        render();
        // What was said is not lost: the sheet opens with it, to be sent again.
        ui.unwritten = { repo: writing.repo, body: writing.context, labels: writing.labels };
        onError(`The issue was not opened: ${reply.error}`);
      }

      return;
    }
  }

  // A lane for each issue being written, among what is worked on.
  function writingLanes() {
    return [...ui.writing.values()].map((writing) => ({
      id: `writing:${writing.id}`,
      item: null,
      writing: writing.id,
      // Not an item: it has nothing to open, to pick in the palette or to clear.
      source: true,
      kind: "issue",
      tag: "New",
      number: null,
      title: plainTitle(writing.context.split("\n")[0]),
      repoName: ui.data?.repos?.find((repo) => repo.path === writing.repo)?.name ?? "",
      group: "work",
      tone: "work",
      stage: "triage",
      stageTitle: "Writing the issue",
      why: writing.activity || "An agent is writing the issue",
      ask: "Open",
      agent: "",
      past: [],
      born: writing.since,
      since: writing.since,
      liveFrom: writing.since,
      next: [],
      score: 0,
      ended: null,
    }));
  }

  return { openCreateIssueDialog, writeIssue, resumeIssues, stopIssue, writingLanes };
}
