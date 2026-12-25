// What the Hub does to one item, or to its work: opens the one an event is about, marks a pull
// request ready, closes an issue, and retries or stops work of another repository.

import { el, errorText, webUrl } from "./dom.js";
import { showToast } from "./toast.js";
import { checksRanOn, itemKey, keepMarkedReady, repoRoute } from "./hub.js";
import { openCloseIssueModal } from "./hub-dialogs.js";
import { fetchJson, postJson, postText } from "./hub-load.js";
import { hubItemId } from "./hub-model.js";
import { reviewStageOf, reviewStandingOf } from "./hub-stages.js";

// Opens `url` in the browser, as a click on a link to it does (src/shell.rs).
function openLink(url) {
  const link = el("a");
  link.href = url;
  link.rel = "noopener noreferrer";
  link.click();
}

// `work` is the Hub's items (hub-work.js), `loading` what reads and changes them (hub-load.js).
export function itemActions({
  ui,
  work,
  loading,
  issueDialogEl,
  startInRepo,
  revealItem,
  render,
  onItems,
  onNotice,
  onError,
}) {
  const { load, setHub, syncPoll, refreshInBackground, markEventsRead, mutateRepo } = loading;

  // Retries a failed or stopped pipeline of another repository in its runner (issue #301).
  async function retryElsewhere(item, pipe) {
    try {
      await startInRepo(item.repoPath, "api/lane/retry", { pipeline: pipe.id });
    } catch (error) {
      onError(errorText(error));
    }
  }

  // Stops run `runId` of another repository's pipeline in its runner, the open project left
  // as it is (issue #340); the Hub reads itself again once it has.
  async function stopElsewhere(item, runId) {
    try {
      await postText(repoRoute("api/run/cancel", item.repoPath), { run: runId });
      onNotice(`Stopping ${runId} in ${item.repoName}`);
      refreshInBackground();
    } catch (error) {
      onError(errorText(error));
    }
  }

  // What the Review stage says of the open draft pull request `number` of `repoPath`, and the
  // way to mark it ready, for the dock of its read-only review (runs-view.js): `{ standing,
  // next, checksRan, markReady(button) }`, or null when it is no open draft. The stage is read
  // from the item on screen when that is the pull request or links it, as its Checks side reads
  // it; else from the pull request's own item. The model is built only for an open draft: the
  // Runs view asks on each of its redraws.
  function draftReviewStep(repoPath, number) {
    const prHub = work.findPrItem(repoPath, number);
    if (!prHub?.isDraft) return null;

    const model = work.buildModel();
    const selected = work.activeUnifiedItem(model);
    const ownId = hubItemId(prHub);
    const linkedPr = selected?.kind === "issue" ? selected.linkedPrItem : null;
    const linked = linkedPr?.number === number && linkedPr.repoPath === prHub.repoPath;
    const item = selected?.id === ownId || linked ? selected : model.byId.get(ownId);
    const stage = reviewStageOf(item);
    if (stage?.prState && stage.prState !== "open") return null;

    return {
      standing: stage?.review ?? reviewStandingOf(null),
      next: stage?.next ?? null,
      checksRan: checksRanOn(prHub),
      markReady: (button) => markHubPrReady(prHub, button),
    };
  }

  /**
   * Opens the item `ev` is about, selecting its repository first when it is not (the Hub sends
   * only selected repositories' items), and marks the event read. An item gone since (closed,
   * merged) is said so, and its event is read all the same: nothing more is to come of it.
   */
  async function openEvent(ev) {
    if (await openItemOf(ev)) void markEventsRead(ev.id);
  }

  /**
   * Opens the issue or pull request `about` names by its repository, kind and number (an
   * event, or an entry of what Autopilot did), as `openEvent` says. Returns whether there is
   * nothing more to try: false only when its repository could not be selected.
   */
  async function openItemOf(about) {
    const find = (hub) =>
      (hub?.items ?? []).find(
        (it) =>
          it.repoPath === about.repoPath && it.kind === about.kind && it.number === about.number,
      );
    let match = find(ui.data);
    const repo = (ui.data?.repos ?? []).find((r) => r.path === about.repoPath);
    if (!match && repo && !repo.selected) {
      // The reply, not `ui.data`: a load started meanwhile may hold the data, from before.
      const next = await mutateRepo({ action: "select", path: repo.path, selected: true });
      if (!next) return false;
      match = find(next);
    }

    if (!match) {
      const text = `#${about.number} is no longer in ${about.repoName}'s list.`;
      const url = webUrl(about.url);
      if (url) showToast(text, "you", { label: "View on GitHub", run: () => openLink(url) });
      else onError(text);

      return true;
    }

    revealItem(match);

    return true;
  }

  async function markHubPrReady(item, button) {
    button.disabled = true;
    const labelEl = button.querySelector("span") ?? button;
    const prev = labelEl.textContent;
    labelEl.textContent = "Marking ready…";
    try {
      await postJson("api/pr/ready", {
        target: item.url || String(item.number),
        repo: item.repoPath,
      });

      // Ready now, though the sync that reads it back is still to come: drawn so at once, so
      // the button does not come back to mark it ready again. A new object, as each item's
      // redraw check is kept by object.
      ui.markedReady.set(itemKey(item), Math.floor(Date.now() / 1000));
      if (ui.data) {
        ui.data = keepMarkedReady(ui.data, ui.markedReady);
        onItems(ui.data);
        render();
      }

      void load({ sync: true });
    } catch (error) {
      onError(errorText(error));
      button.disabled = false;
      labelEl.textContent = prev;
    }
  }

  function openCloseIssueDialog(item) {
    if (item?.kind !== "issue") return;

    const closedKey = itemKey(item);
    const closedId = hubItemId(item);
    openCloseIssueModal({
      dialog: issueDialogEl,
      item,
      fetchJson,
      onClosed(reply, { postedComment }) {
        ui.loadSeq += 1;
        if (reply?.hub) setHub(reply.hub);
        ui.manualStageByItem.delete(closedId);
        ui.reviewSubModeByItem.delete(closedId);
        ui.mergeSubModeByItem.delete(closedId);
        if (ui.selectedKey === closedKey) ui.selectedKey = null;
        if (ui.choicesFor === closedKey) ui.choicesFor = null;
        if (ui.selectedId === closedId) ui.selectedId = null;
        ui.lastAutoSyncMs = Date.now();
        syncPoll();
        render();
        if (reply?.commentError) {
          onError(
            `Closed #${item.number} on GitHub, but posting the closing comment failed: ${reply.commentError}`,
          );
        } else if (postedComment) {
          onNotice(`Closed #${item.number} and posted closing comment.`);
        } else {
          onNotice(`Closed #${item.number} on GitHub.`);
        }
      },
    });
  }

  return {
    retryElsewhere,
    stopElsewhere,
    draftReviewStep,
    openEvent,
    openItemOf,
    markHubPrReady,
    openCloseIssueDialog,
  };
}
