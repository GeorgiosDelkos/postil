// The page of one item of the Hub: its name, its stages in a row, and under them the one shown,
// drawn here (hub-stage-page.js) or by the Work or Plan view mounted in it.

import { iconButton } from "./cockpit-parts.js";
import { el, keepFocus, plainButton } from "./dom.js";
import { elsewhereStandOf } from "./hub-merge.js";
import { duplicateNote } from "./hub.js";
import {
  availableEmbeddedKeyForStage,
  fixNoticeOf,
  hasDualPlanModes,
  issueNoticeOf,
  itemHasPr,
  ownFixNoticeOf,
  planGateOf,
  resolveEmbeddedTarget,
  reviewEmbedsWork,
  reviewStandingOf,
  reviewSubModeFor,
} from "./hub-stages.js";
import { laneOf, laneTag, plainTitle } from "./line-model.js";
import { elsewhereMergeId } from "./pipeline-rules.js";
import { summarizePostFixReview } from "./review-standing.js";
import { inspectedStage } from "./timeline-model.js";
import { uiIcon } from "./ui-icons.js";

// Whether the engineer writes in the open item's own page, and not in the Work or Plan view
// mounted in it. A box hidden under those views keeps the focus for a frame.
export function writesInPage(dom) {
  const box = document.activeElement;
  if (dom.wbScroll.hidden || !box?.matches("textarea, input")) return false;

  return dom.wbScroll.contains(box);
}

// `work` is the Hub's items (hub-work.js), `renderStagePage` draws a stage's own page,
// `mergeSays` what a merge from it says (hub-merge.js), `openPrSays` what its Open PR stage does of
// work elsewhere (hub-open-pr.js), and `nextKey` names what waits next.
export function itemPage({
  ui,
  work,
  getRunsMain,
  getPlanView,
  findPlanForIssue,
  renderStagePage,
  mergeSays,
  openPrSays,
  nextKey,
  backToLine,
  render,
}) {
  // An item's text for the draw's digest, kept per item object: a keystroke in the search
  // box draws the same objects again, and would otherwise serialize every body and check.
  const itemDigests = new WeakMap();
  function itemDigest(item) {
    let digest = itemDigests.get(item);
    if (digest === undefined) {
      digest = JSON.stringify(item);
      itemDigests.set(item, digest);
    }
    return digest;
  }

  // Takes the Work and Plan views out of the item's page, but for the one `keepKind` names.
  function clearEmbeddedWork({ keepKind = null } = {}) {
    const runsMain = getRunsMain?.();
    if (keepKind !== "runs" && runsMain?.isEmbedded?.()) {
      runsMain.unmountEmbedded();
    }

    const planMain = getPlanView?.();
    if (keepKind !== "plan" && planMain?.isEmbedded?.()) {
      planMain.unmountEmbedded();
    }

    if (!keepKind && ui.dom) {
      ui.dom.wbEmbedded.hidden = true;
      ui.dom.wbScroll.hidden = false;
    }
  }

  // Draws the stages of `selected` and, under them, the one shown.
  function renderItem(dom, selected, settingsView, minuteBucket, localPipelineIds = null) {
    const timeline = selected.timeline;
    // Written in, the page keeps its stage and its side until the engineer picks another: one
    // that came by itself would take the box away.
    const picked = ui.stagePickedFor === selected.id;
    const isHeld = !picked && ui.shownStage?.id === selected.id && writesInPage(dom);
    const manualStageId = isHeld
      ? ui.shownStage.stageId
      : (ui.manualStageByItem.get(selected.id) ?? null);
    const activeStage = inspectedStage(timeline, manualStageId);
    dom.spine.render(selected.id, timeline, activeStage);
    ui.shownStage = { id: selected.id, lane: laneOf(selected), stageId: activeStage?.id ?? null };
    ui.stagePickedFor = null;

    const planSubMode = ui.planSubModeByItem.get(selected.id) ?? "gate";
    const reviewSubMode = isHeld
      ? "ci"
      : (ui.reviewSubModeByItem.get(selected.id) ??
        reviewSubModeFor(selected, activeStage, { localPipelineIds }));
    const mergeSubMode = ui.mergeSubModeByItem.get(selected.id) ?? "checklist";
    const choseFix = isHeld
      ? { pipelineId: selected.unpushedFix?.pipelineId, shown: false }
      : ui.fixShownByItem.get(selected.id);
    const fix = fixNoticeOf(selected, activeStage, choseFix);
    // Gone, pushed or let go of: a later fix starts from where its push leads again.
    if (!fix) ui.fixShownByItem.delete(selected.id);
    const embeddedTarget = fix?.shown
      ? { kind: "runs", key: `pipeline:${fix.pipelineId}`, prViewTab: null }
      : isHeld
        ? null
        : resolveEmbeddedTarget(selected, activeStage, {
            planSubMode,
            reviewSubMode,
            mergeSubMode,
            localPipelineIds,
          });
    const availEmbedKey = availableEmbeddedKeyForStage(selected, activeStage, {
      localPipelineIds,
    });
    const showPlanToggle = hasDualPlanModes(selected, activeStage, { localPipelineIds });

    // An issue's own page shows the pull request its thread opened before the Hub has read it.
    const hasPrForSubToggle =
      selected.kind === "pr" ? Boolean(selected.hubItem) : itemHasPr(selected);
    const showReviewToggle =
      activeStage?.id === "review_ci" && Boolean(availEmbedKey) && hasPrForSubToggle;
    const showMergeToggle = activeStage?.id === "merge" && Boolean(availEmbedKey);
    const ownFix = showReviewToggle
      ? ownFixNoticeOf(selected, activeStage, Boolean(embeddedTarget))
      : null;
    // The newer fix is told of first, unless the earlier one may still be pushed.
    const fixNotice = fix && !fix.outdated ? fix : (ownFix ?? fix);
    if (fixNotice) renderFixNotice(dom, selected, fixNotice);
    else if (selected === ui.keptItem) renderKeptNotice(dom, selected);
    else renderIssueNotice(dom, selected, issueNoticeOf(selected, activeStage));

    // The two ways to look at the stage, for one that has two.
    let modes = [];
    if (showPlanToggle) {
      // The other side of an attached plan: a gate, or a lane that ended while it planned.
      const lane = planGateOf(selected, localPipelineIds) ? "Gate" : "Lane";
      modes = modeChoices(selected, ui.planSubModeByItem, planSubMode, [
        ["gate", lane],
        ["plan", "Plan"],
      ]);
    } else if (showReviewToggle) {
      // Beside the work that built or fixed it, its own page is the review, and comes first.
      const sides = reviewEmbedsWork(selected, { localPipelineIds })
        ? [
            ["ci", "Review"],
            ["embedded", "Work"],
          ]
        : [
            ["embedded", "Review"],
            ["ci", "Checks"],
          ];
      modes = modeChoices(selected, ui.reviewSubModeByItem, reviewSubMode, sides);
    } else if (showMergeToggle) {
      modes = modeChoices(selected, ui.mergeSubModeByItem, mergeSubMode, [
        ["checklist", "Merge"],
        ["embedded", "Work"],
      ]);
    }

    renderItemHead(dom, selected, modes);
    dom.itemView.classList.toggle("is-embedded", Boolean(embeddedTarget));

    // The work's own card names the pull request, not what marking it ready does and does not.
    const saysMore = activeStage?.id === "review_ci" && Boolean(activeStage.subline);
    dom.itemView.classList.toggle("keeps-say", saysMore);

    if (embeddedTarget) {
      mountWork(dom, embeddedTarget, picked);

      return;
    }

    clearEmbeddedWork();
    const stageKey = `${selected.id}::${activeStage?.id ?? ""}`;
    const wbDigest = stageDigest(selected, activeStage, settingsView, [
      stageKey,
      nextKey(),
      reviewSubMode,
      mergeSubMode,
      Boolean(availEmbedKey),
      activeStage?.id === "merge" ? mergeSays(selected, availEmbedKey) : null,
      activeStage?.id === "open_pr"
        ? openPrSays(selected, selected.pipeline ?? selected.hubItem?.pipeline)
        : null,
    ]);

    const wbFocused = dom.workbenchCol.contains(document.activeElement);
    const ageMoved = minuteBucket !== ui.inspMinute && !wbFocused;
    if (wbDigest === ui.wbDigest && !ageMoved) return;

    ui.wbDigest = wbDigest;
    ui.inspMinute = minuteBucket;
    const prevScroll = stageKey === ui.lastStageKey ? dom.wbScroll.scrollTop : 0;
    ui.lastStageKey = stageKey;
    const inView = prevScroll > 0 ? sectionInView(dom.wbScroll) : null;
    keepFocus(
      dom.workbenchCol,
      () => renderStagePage(dom, selected, activeStage, settingsView, localPipelineIds),
      { preventScroll: true },
    );
    dom.wbScroll.scrollTop = prevScroll;
    // What is read stays where it was when what stands above it grew.
    const read = inView && drawnNow(dom.wbScroll, inView.node);
    if (read) dom.wbScroll.scrollTop += read.getBoundingClientRect().top - inView.top;
  }

  // The section `node` of the page `scroll` shows as it is drawn now, some being made anew.
  function drawnNow(scroll, node) {
    if (node.isConnected) return node;

    const sections = [...(scroll.firstElementChild?.children ?? [])];

    return sections.find(({ className }) => className === node.className) ?? null;
  }

  // The section of the stage's page at the top of what `scroll` shows, and where it stands.
  function sectionInView(scroll) {
    const { top } = scroll.getBoundingClientRect();
    const sections = [...(scroll.firstElementChild?.children ?? [])];
    const node = sections.find((each) => each.getBoundingClientRect().bottom > top + 24);

    return node ? { node, top: node.getBoundingClientRect().top } : null;
  }

  // Shows the Plan or the Work view in the item's page, in place of what the Hub draws itself,
  // at what `resolveEmbeddedTarget` found. With `atRoot`, the Work view opens at the stage's
  // own view, not at a run opened under it before.
  function mountWork(dom, { kind, key, prViewTab }, atRoot) {
    clearEmbeddedWork({ keepKind: kind });
    dom.wbScroll.hidden = true;
    dom.wbFooter.hidden = true;
    dom.wbEmbedded.hidden = false;
    ui.wbDigest = null;
    if (kind === "plan") {
      getPlanView().mountEmbedded(dom.wbEmbedded, key);

      return;
    }

    getRunsMain().mountEmbedded(dom.wbEmbedded, key, { prViewTab, atRoot });
  }

  // Everything the page of `stage` of `selected` draws, and `more`, as one text: it is drawn
  // again only when this changes, so what a stage newly reads goes here too.
  function stageDigest(selected, stage, settingsView, more) {
    const { hubItem: item, plan, thread, linkedPrItem } = selected;
    const settings = settingsView?.settings;
    const planOfIssue =
      item?.kind === "issue" ? findPlanForIssue(item.repoPath, item.number)?.id : null;
    const issuesOfPr = work.linkedOpenIssuesForPr(linkedPrItem ?? item);
    const says = [
      ...more,
      ui.chosenLane,
      ui.baseLane,
      ui.prMode,
      ui.rosterExpanded,
      [...ui.discarding],
      ui.customStages,
      ui.humanGate,
      ui.stagePreview,
      ui.stagePreviewError,
      ui.evaluatingKey,
      ui.launching,
      ui.modelsSeq,
      ui.reviewStarting,
      Boolean(ui.data?.ghAvailable),
      settings?.effort,
      settings?.enabledAgents,
      settings?.reviewers?.length,
      selected.isActiveRepo,
      planOfIssue,
      issuesOfPr.map(({ issue, closes }) => [closes, itemDigest(issue)]),
      plan && [
        plan.id,
        plan.updatedAt,
        plan.status,
        plan.title,
        plan.document?.goal,
        plan.document?.steps?.length,
        plan.judge?.verdict,
        plan.judge?.summary,
        plan.lastError,
      ],
      pipelineSays(selected.pipeline),
      selected.isAnswered,
      selected.pipeline?.waiting,
      pipelineSays(selected.prReviewPipeline),
      foundSays(selected.foundReview),
      elsewhereMergeId(selected),
      elsewhereStandOf(selected),
      ui.data?.repos?.find((repo) => repo.path === selected.repoPath)?.exists,
      thread && [thread.state, thread.tip, thread.pullRequest],
      stage && [stage.headline, stage.state, stage.review, stage.next, stage.prState],
      reviewStandingOf(selected),
      reviewSayOf(selected),
      // Why the Merge stage's merge was refused, said in place.
      ui.mergeRefusedByItem.get(selected.id),
      // Hangs on another item: the issue it repeats, which may close.
      item ? duplicateNote(item, ui.data?.items) : null,
    ];

    return [
      JSON.stringify(says),
      item ? itemDigest(item) : "",
      linkedPrItem ? itemDigest(linkedPrItem) : "",
    ].join("\n");
  }

  // What a stage page draws of pipeline `pipe`, for the redraw check.
  function pipelineSays(pipe) {
    if (!pipe) return null;

    const stages = (pipe.stages ?? []).map((stage) => [stage.status, stage.runId, stage.effortRan]);

    return [pipe.id, pipe.status, pipe.currentStage, stages];
  }

  // What a stage page draws of what `review` found (pr-found.js), for the redraw check.
  function foundSays(review) {
    const findings = (review?.findings ?? []).map(({ id, settled }) => [id, settled]);

    return [review?.id, review?.status, Boolean(review?.prReviewSubmitted), findings];
  }

  // What the review of `selected` by the settings' reviewers came to, for the redraw check.
  function reviewSayOf(selected) {
    const review = selected.prPostFixReview ?? selected.postFixReview;
    const { label, findings, failed, stopped } = summarizePostFixReview(review);

    return [
      label,
      findings,
      failed,
      stopped,
      (review?.findings ?? []).map((each) => [each.id, each.verdict?.word ?? null]),
    ];
  }

  // `[{ label, on, pick }]` for each of `sides` (`[mode, label]`), the ways to look at a stage;
  // `map` holds the one chosen for each item, and `shown` is the one `selected` shows.
  function modeChoices(selected, map, shown, sides) {
    return sides.map(([mode, label]) => ({
      label,
      on: mode === shown,
      pick() {
        map.set(selected.id, mode);
        render();
      },
    }));
  }

  // The item's name between the way back and, for a stage with two ways to look at it, the two.
  function renderItemHead(dom, selected, modes) {
    const tag = laneTag({
      number: selected.number ?? null,
      kind: selected.kind,
      item: selected,
    });
    const where = [selected.repoName, tag].filter(Boolean).join(" ");
    const digest = JSON.stringify([selected.id, selected.title, where, modes]);
    if (digest === ui.headDigest) return;

    ui.headDigest = digest;
    const back = iconButton("chevronLeft", "Timeline (esc)", backToLine);
    back.classList.add("item-back");
    back.dataset.focusKey = "item-back";
    const title = el("h1", "item-title", plainTitle(selected.title));
    title.title = title.textContent;
    title.tabIndex = -1;
    title.dataset.focusKey = "item-title";
    const end = el("div", "item-end");
    if (modes.length > 0) {
      const group = el("div", "segmented");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", "Show");
      for (const mode of modes) {
        const button = plainButton("segment", mode.label);
        button.dataset.focusKey = `mode:${mode.label}`;
        button.setAttribute("aria-pressed", String(mode.on));
        button.addEventListener("click", mode.pick);
        group.append(button);
      }

      end.append(group);
    }

    // A narrow window cuts the repository's name, never the number after it.
    const place = el("span", "item-tag num");
    place.title = where;
    if (selected.repoName) place.append(el("span", "item-repo", `${selected.repoName} `));
    if (tag) place.append(el("span", "", tag));
    end.append(place);
    keepFocus(dom.head, () => dom.head.replaceChildren(back, title, end));
  }

  // The row over a pull request's page that says a fix of it is not pushed, and leads to the
  // fix's own thread, where Push is, or back to what the page showed. That of the page's `own`
  // fix leads to its Work side, and goes.
  function renderFixNotice(dom, selected, fix) {
    const digest = JSON.stringify([selected.id, fix]);
    if (digest === ui.noticeDigest) return;

    ui.noticeDigest = digest;
    const row = plainButton(`sheet-row is-link ${fix.outdated ? "tone-rest" : "tone-you"}`);
    row.dataset.focusKey = "fix-notice";
    row.dataset.shown = String(fix.shown);
    row.dataset.outdated = String(fix.outdated);
    row.append(
      uiIcon(fix.outdated ? "alertCircle" : "cloud"),
      el("span", "sheet-row-text", fix.text),
    );
    row.append(el("span", "sheet-row-say", fix.shown ? "Back" : "Open"));
    row.title = fix.shown
      ? "Back to what this pull request's page showed"
      : fix.outdated
        ? "Open the fix's thread, to read it or drop it"
        : "Open the fix's thread, where its commits are pushed from";
    row.addEventListener("click", () => {
      if (fix.own) {
        const isFocused = document.activeElement === row;
        ui.reviewSubModeByItem.set(selected.id, "embedded");
        render();
        if (isFocused) dom.head.querySelector('.segment[aria-pressed="true"]')?.focus();

        return;
      }

      ui.fixShownByItem.set(selected.id, { pipelineId: fix.pipelineId, shown: !fix.shown });
      render();
    });
    keepFocus(dom.notice, () => dom.notice.replaceChildren(row));
  }

  // The row over the page of `selected`, listed no more, that stays for what is written in it.
  function renderKeptNotice(dom, selected) {
    const pull = selected.kind === "pr" ? selected.hubItem : selected.linkedPrItem;
    const what = pull ? "pull request" : selected.kind === "issue" ? "issue" : "work";
    const how =
      { merged: "was merged", closed: "was closed without merging", gone: "is no longer open" }[
        pull?.endedAs
      ] ?? "is not listed any more";
    const says = `This ${what} ${how}. The page stays until you leave it`;
    const digest = JSON.stringify([selected.id, says]);
    if (digest === ui.noticeDigest) return;

    ui.noticeDigest = digest;
    const row = plainButton("sheet-row is-link tone-you");
    row.dataset.focusKey = "kept-notice";
    row.append(
      uiIcon("alertCircle"),
      el("span", "sheet-row-text", says),
      el("span", "sheet-row-say", "Leave"),
    );
    row.title = "Back to the timeline";
    row.addEventListener("click", backToLine);
    dom.notice.replaceChildren(row);
  }

  // The row over an issue's page that says it changed on GitHub under its work (`notice`), and
  // leads to its words as they are now, on the Triage stage. Empty without one.
  function renderIssueNotice(dom, selected, notice) {
    const digest = JSON.stringify([selected.id, notice]);
    if (digest === ui.noticeDigest) return;

    ui.noticeDigest = digest;
    if (!notice) {
      dom.notice.replaceChildren();

      return;
    }

    const row = plainButton("sheet-row is-link tone-you");
    row.dataset.focusKey = "issue-notice";
    row.append(uiIcon("alertCircle"), el("span", "sheet-row-text", notice.text));
    row.append(el("span", "sheet-row-say", notice.closed ? "Look" : "Read it"));
    row.title = notice.closed ? "The issue, as Postil last read it" : "What the issue says now";
    row.addEventListener("click", () => {
      const isFocused = document.activeElement === row;
      ui.manualStageByItem.set(selected.id, "triage");
      render();
      if (isFocused) {
        dom.itemView.querySelector('.spine-stage[data-stage-id="triage"]')?.focus();
      }
    });
    keepFocus(dom.notice, () => dom.notice.replaceChildren(row));
  }

  return { renderItem, clearEmbeddedWork };
}
