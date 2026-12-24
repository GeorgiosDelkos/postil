// Inline PR Review & Submit inspector for the unified Work view: diff-first PR review with
// clickable line numbers for persisted manual comments, editable/checkable agent findings,
// automatic GitHub verdict, one-click Post Review & Fix, audit log tab, and review submission.

import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import { hero, iconButton, pill } from "./cockpit-parts.js";
import { markReadyPill } from "./hub-stages.js";
import { el, focusUnlessTyping, isComposing, postilCheckbox } from "./dom.js";
import { showError, showToast } from "./toast.js";
import { confirmOf } from "./confirm-keys.js";
import { markdownView } from "./markdown-view.js";
import { parsePatch } from "./patch.js";
import {
  autoPrVerdict,
  draftsLeftAfterPost,
  draftsLeftOut,
  formatPrReviewFixInstructions,
  movedSinceReview,
  noFindingsText,
  partlyRead,
  postedReviewLine,
  prReviewDock,
  pruneStale,
  shownCommit,
  verdictMeta,
} from "./reviews-overview.js";

function sideLabel(side) {
  return side === "LEFT" ? "Old line" : "New line";
}

export function prReviewPanel({
  openFileAtLine,
  onPrSubmitted,
  onPostAndFixPr = null,
  hubPrOf = null,
  onRedraw,
}) {
  // Inline PR review draft state keyed by pipeline id.
  const prDrafts = new Map();
  const prSubmitting = new Map();
  const prErrors = new Map();

  // Pipelines whose review was posted but not recorded by the server: posting again would post
  // it twice, so Post stays off for them until the page reloads.
  const prPostedUnrecorded = new Set();

  // Pipelines whose review was just posted from here: once the page reads it back as posted,
  // Post moves to the drawer, and the focus it had goes to what then leads.
  const prFocusAfterPost = new Set();

  // Snapshots whose review posted cleanly but whose follow-up Fix PR launch failed: retrying
  // launches only the fix pipeline without posting a duplicate review to GitHub.
  const prPendingFix = new Map();

  // Loaded PR diff + manual draft comments keyed by PR number.
  const prDiffs = new Map();
  const parsedDiffCache = new WeakMap();

  function prDiffStateFor(number) {
    let st = prDiffs.get(number);
    if (!st) {
      st = {
        views: new Map(),
        draftComments: [],
        draftsLoaded: false,
        draftsLoading: false,
        draftsError: null,
        draftsVersion: 0,
        editingCommentIdx: null,
        editingCommentText: null,
        composer: null,
        saving: Promise.resolve(),
      };
      prDiffs.set(number, st);
    }
    return st;
  }

  function diffViewOf(st, id) {
    let view = st.views.get(id);
    if (!view) {
      // Diff-first: open by default so engineers evaluate findings directly against the code.
      view = {
        open: true,
        loading: false,
        error: null,
        detail: null,
        expandedFiles: new Set(),
        cachedEl: null,
        cachedDetail: null,
        cachedLoading: null,
        cachedError: null,
        highlighted: false,
        highlightPending: 0,
      };
      st.views.set(id, view);
    }
    return view;
  }

  function clearCachedDiff(view) {
    view.cachedEl = null;
    view.cachedDetail = null;
    view.cachedLoading = null;
    view.cachedError = null;
    view.highlighted = false;
    view.highlightPending = 0;
  }

  function highlightDiffView(view, container, rootEl) {
    const unhighlightedSel = '.changes-text[data-lang]:not([data-highlighted="1"])';
    if (!container.querySelector(unhighlightedSel)) {
      if (!rootEl.querySelector(unhighlightedSel)) view.highlighted = true;

      return;
    }

    view.highlightPending += 1;
    void highlightDiffContainer(container, {
      isStale: () => !container.isConnected || view.cachedEl !== rootEl,
      onDone: () => {
        if (view.cachedEl === rootEl && !rootEl.querySelector(unhighlightedSel)) {
          view.highlighted = true;
        }
      },
    }).finally(() => {
      if (view.cachedEl === rootEl) {
        view.highlightPending = Math.max(0, view.highlightPending - 1);
      }
    });
  }

  function forgetGonePrs(prPipelines) {
    const ids = new Set(prPipelines.map((p) => p.id));
    const numbers = new Set(prPipelines.map((p) => p.number));
    pruneStale(prDrafts, ids, (draft) => Boolean(draft.summary?.trim()));
    const loading = (diff) => [...diff.views.values()].some((view) => view.loading);
    pruneStale(prDiffs, numbers, (diff) => loading(diff) || Boolean(diff.composer?.text?.trim()));
    for (const diff of prDiffs.values()) {
      pruneStale(diff.views, ids, (view) => view.loading);
    }

    pruneStale(prErrors, ids);
    pruneStale(prPendingFix, ids);
  }

  function draftHolder(prPipelines) {
    const posting = prSubmitting.keys().next();
    if (!posting.done) return { pipelineId: posting.value };

    const listed = new Set(prPipelines.map((p) => p.id));
    for (const [id, draft] of prDrafts) {
      if (!listed.has(id)) continue;
      if (draft.summary?.trim() || draft.editingFinding !== null) return { pipelineId: id };
    }

    for (const [number, diff] of prDiffs) {
      const composer = diff.composer;
      if (composer?.text?.trim() && listed.has(composer.pipeline)) {
        return { pipelineId: composer.pipeline, diffOf: number };
      }
      if (diff.editingCommentIdx !== null) {
        const match = prPipelines.find((p) => p.number === number);
        if (match) return { pipelineId: match.id };
      }
    }

    return null;
  }

  function openDiffFor(pipelineId, number) {
    diffViewOf(prDiffStateFor(number), pipelineId).open = true;
  }

  async function savedDraftComments(response) {
    if (!response.ok) {
      const why = (await response.text()) || `HTTP ${response.status}`;
      throw new Error(`The saved diff comments could not be read: ${why}`);
    }
    const saved = await response.json();
    return Array.isArray(saved) ? saved : [];
  }

  async function loadPrDiffAndDrafts(pr) {
    const { number } = pr;
    const drafts = prDiffStateFor(number);
    const st = diffViewOf(drafts, pr.id);
    const needDiff = st.open && !st.detail && !st.loading && !st.error;
    const needDrafts = !drafts.draftsLoaded && !drafts.draftsLoading && !drafts.draftsError;
    if (!needDiff && !needDrafts) return;

    if (needDiff) {
      st.loading = true;
      st.error = null;
    }

    if (needDrafts) {
      drafts.draftsLoading = true;
      drafts.draftsError = null;
    }

    onRedraw();
    try {
      const query = `number=${encodeURIComponent(number)}&pipeline=${encodeURIComponent(pr.id)}`;
      const draftsVersionBefore = drafts.draftsVersion;
      const [diffOutcome, draftOutcome] = await Promise.allSettled([
        needDiff ? fetch(`api/pr/diff?${query}`) : Promise.resolve(null),
        needDrafts
          ? fetch(`api/pr/draft-comments?number=${encodeURIComponent(number)}`)
          : Promise.resolve(null),
      ]);
      if (needDiff) {
        if (diffOutcome.status === "rejected") {
          st.error = String(diffOutcome.reason?.message ?? diffOutcome.reason);
        } else if (diffOutcome.value) {
          const diffRes = diffOutcome.value;
          if (!diffRes.ok) st.error = (await diffRes.text()) || `HTTP ${diffRes.status}`;
          else st.detail = await diffRes.json();
        }
      }

      if (needDrafts && !drafts.draftsLoaded && drafts.draftsVersion === draftsVersionBefore) {
        if (draftOutcome.status === "rejected") {
          drafts.draftsError = String(draftOutcome.reason?.message ?? draftOutcome.reason);
        } else if (draftOutcome.value) {
          try {
            const saved = await savedDraftComments(draftOutcome.value);
            if (!drafts.draftsLoaded && drafts.draftsVersion === draftsVersionBefore) {
              drafts.draftComments = saved;
              drafts.draftsLoaded = true;
            }
          } catch (err) {
            drafts.draftsError = String(err?.message ?? err);
          }
        }
      }
    } finally {
      if (needDiff) st.loading = false;
      if (needDrafts) drafts.draftsLoading = false;
      onRedraw();
    }
  }

  async function togglePrDiff(pr) {
    const { number } = pr;
    const drafts = prDiffStateFor(number);
    const st = diffViewOf(drafts, pr.id);
    if (st.open) {
      st.open = false;
      clearCachedDiff(st);
      onRedraw();

      return;
    }

    st.open = true;
    st.error = null;
    if (!drafts.draftsLoaded) drafts.draftsError = null;
    if ((!st.detail && !st.loading) || (!drafts.draftsLoaded && !drafts.draftsLoading)) {
      await loadPrDiffAndDrafts(pr);
    } else {
      onRedraw();
    }
  }

  function holdsComment(diffState) {
    if (!diffState.composer?.text?.trim()) return false;
    showToast("Add or cancel the comment you are writing first.", "you");
    return true;
  }

  async function saveDraftComments(number, st) {
    try {
      const response =
        st.draftComments.length > 0
          ? await fetch("api/pr/draft-comments", {
              method: "POST",
              body: JSON.stringify({ number, comments: st.draftComments }),
            })
          : await fetch(`api/pr/draft-comments?number=${encodeURIComponent(number)}`, {
              method: "DELETE",
            });
      if (!response.ok) throw new Error((await response.text()) || `HTTP ${response.status}`);
    } catch (error) {
      showError(`The draft comments on PR #${number} were not saved: ${error?.message ?? error}`);
    }
  }

  function persistPrDraftComments(number, comments) {
    const st = prDiffStateFor(number);
    st.draftsVersion += 1;
    st.draftComments = comments;
    onRedraw();
    st.saving = st.saving.then(() => saveDraftComments(number, st));

    return st.saving;
  }

  function clearPosted(draft, number, sent) {
    draft.summary = "";
    const diffState = prDiffs.get(number);
    if (!diffState || sent.length === 0) return;

    diffState.editingCommentIdx = null;
    diffState.editingCommentText = null;
    void persistPrDraftComments(number, draftsLeftAfterPost(diffState.draftComments, sent));
  }

  function prDraftFor(pr) {
    const findingIds = (pr.findings ?? []).map((f) => f.id);
    const manualCount = prDiffs.get(pr.number)?.draftComments?.length ?? 0;
    let draft = prDrafts.get(pr.id);
    if (!draft) {
      draft = {
        included: new Set(findingIds),
        knownFindings: new Set(findingIds),
        edits: new Map(),
        editingFinding: null,
        editingFindingText: null,
        verdict: autoPrVerdict(pr.status, findingIds.length + manualCount),
        summary: "",
      };
      prDrafts.set(pr.id, draft);
    } else {
      for (const id of findingIds) {
        if (!draft.knownFindings.has(id)) {
          draft.knownFindings.add(id);
          draft.included.add(id);
        }
      }
      const includedCount = findingIds.filter((id) => draft.included.has(id)).length;
      draft.verdict = autoPrVerdict(pr.status, includedCount + manualCount);
    }

    return draft;
  }

  function parsedDiffFor(detail) {
    if (!detail) return [];

    let cached = parsedDiffCache.get(detail);
    if (!cached) {
      cached = parsePatch(detail.diff ?? "");
      parsedDiffCache.set(detail, cached);
    }

    return cached;
  }

  function collectValidatedSnapshot(pr, draft, manualComments) {
    const findings = [];
    for (const finding of pr.findings ?? []) {
      if (!draft.included.has(finding.id)) continue;

      const customText = draft.edits.get(finding.id);
      let body = customText !== undefined ? customText : finding.text;
      if (customText === undefined && finding.fix) body += `\n\nSuggested fix: ${finding.fix}`;
      if (finding.memory) body += `\n\n_(Team memory: \`${finding.memory}\`)_`;
      const trimmedPath = typeof finding.path === "string" ? finding.path.trim() : "";
      const validLine = Number.isInteger(finding.line) && finding.line >= 1 ? finding.line : null;
      findings.push({ id: finding.id, path: trimmedPath || null, line: validLine, body });
    }
    return { findings, manualComments, summary: draft.summary.trim() };
  }

  async function postPrReview(pr, draft) {
    const diffState = prDiffStateFor(pr.number);
    if (!diffState.draftsLoaded) {
      const res = await fetch(`api/pr/draft-comments?number=${encodeURIComponent(pr.number)}`);
      const saved = await savedDraftComments(res);
      if (!diffState.draftsLoaded) {
        diffState.draftComments = saved;
        diffState.draftsLoaded = true;
      }
    }

    const sent = [...diffState.draftComments];
    const snapshot = collectValidatedSnapshot(pr, draft, sent);
    const comments = [];
    const generalFindings = [];
    for (const item of snapshot.findings) {
      if (item.path && item.line) {
        comments.push({ path: item.path, line: item.line, body: item.body });
      } else {
        generalFindings.push(`- **${item.id}**: ${item.body}`);
      }
    }

    const firstDraft = comments.length;
    for (const { path, line, side, body, commit } of sent) {
      comments.push({ path, line, side: side || "RIGHT", body, ...(commit ? { commit } : {}) });
    }

    let finalBody = snapshot.summary;
    if (generalFindings.length > 0) {
      const section = `### Additional Findings\n${generalFindings.join("\n")}`;
      finalBody = finalBody ? `${finalBody}\n\n${section}` : section;
    }

    const verdict = autoPrVerdict(pr.status, snapshot.findings.length + sent.length);
    draft.verdict = verdict;

    const response = await fetch("api/pr/submit-review", {
      method: "POST",
      body: JSON.stringify({
        pipeline: pr.id,
        number: pr.number,
        verdict,
        body: finalBody,
        comments,
        lastSubmittedAt: pr.prReviewSubmitted?.submittedAt ?? null,
      }),
    });
    if (!response.ok) {
      const message = await response.text();
      throw new Error(message || `HTTP ${response.status}`);
    }

    const outcome = await response.json().catch(() => null);
    const kept = draftsLeftOut(sent, firstDraft, outcome?.leftOut);
    clearPosted(
      draft,
      pr.number,
      sent.filter((comment) => !kept.includes(comment)),
    );
    if (outcome?.notRecorded) {
      prPostedUnrecorded.add(pr.id);
      throw new Error(outcome.notRecorded);
    }

    const inlineCount = outcome?.inlinePosted ?? comments.length;
    const foldedCount = outcome?.foldedIntoBody ?? 0;
    const detail =
      foldedCount > 0
        ? `${inlineCount} inline, ${foldedCount} folded into body`
        : `${inlineCount} inline comments`;
    const leftOut = outcome?.leftOut?.length ?? 0;
    const unposted =
      leftOut > 0
        ? ` ${leftOut} did not fit in its body${kept.length > 0 ? `; ${kept.length} kept as drafts` : ""}.`
        : "";
    const downgraded =
      outcome?.effectiveVerdict === "comment" && verdict !== "comment"
        ? " Posted as comment on your own PR."
        : "";
    onPrSubmitted(`Submitted review to PR #${pr.number} (${detail}).${downgraded}${unposted}`);

    return snapshot;
  }

  async function launchFixFromSnapshot(pr, snapshot, { headRef = null, baseRef = null } = {}) {
    if (!onPostAndFixPr) return;
    if (snapshot.findings.length + snapshot.manualComments.length === 0) return;

    const fixInstructions = formatPrReviewFixInstructions(pr, snapshot);
    await onPostAndFixPr({ pr, fixInstructions, headRef, baseRef });
    prPendingFix.delete(pr.id);
  }

  async function retryPendingFix(pr) {
    const pending = prPendingFix.get(pr.id);
    if (!pending || prSubmitting.has(pr.id)) return;

    prSubmitting.set(pr.id, "retryFix");
    prErrors.delete(pr.id);
    onRedraw();
    try {
      await launchFixFromSnapshot(pr, pending.snapshot, {
        headRef: pending.headRef,
        baseRef: pending.baseRef,
      });
    } catch (error) {
      prErrors.set(
        pr.id,
        `Review already posted to PR #${pr.number}, but could not start fix: ${error?.message ?? error}`,
      );
    } finally {
      prSubmitting.delete(pr.id);
      onRedraw();
    }
  }

  async function startFixOnly(pr, { headRef = null, baseRef = null } = {}) {
    if (prSubmitting.has(pr.id) || !onPostAndFixPr) return;

    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const snapshot = collectValidatedSnapshot(pr, draft, [...diffState.draftComments]);
    if (snapshot.findings.length + snapshot.manualComments.length === 0) return;

    prSubmitting.set(pr.id, "retryFix");
    prErrors.delete(pr.id);
    onRedraw();
    try {
      await launchFixFromSnapshot(pr, snapshot, { headRef, baseRef });
    } catch (error) {
      prErrors.set(pr.id, `Could not start fix for PR #${pr.number}: ${error?.message ?? error}`);
    } finally {
      prSubmitting.delete(pr.id);
      onRedraw();
    }
  }

  async function submitPrReview(pr, { fixAfter = false, headRef = null, baseRef = null } = {}) {
    if (prSubmitting.has(pr.id) || prPostedUnrecorded.has(pr.id)) return;

    const draft = prDraftFor(pr);
    prSubmitting.set(pr.id, fixAfter ? "fix" : "post");
    prErrors.delete(pr.id);
    onRedraw();
    let postedSnapshot = null;
    try {
      postedSnapshot = await postPrReview(pr, draft);
      prFocusAfterPost.add(pr.id);
    } catch (error) {
      prErrors.set(pr.id, String(error?.message ?? error));
      prSubmitting.delete(pr.id);
      onRedraw();

      return;
    }

    if (
      fixAfter &&
      onPostAndFixPr &&
      postedSnapshot &&
      postedSnapshot.findings.length + postedSnapshot.manualComments.length > 0
    ) {
      try {
        await launchFixFromSnapshot(pr, postedSnapshot, { headRef, baseRef });
      } catch (error) {
        prPendingFix.set(pr.id, { snapshot: postedSnapshot, headRef, baseRef });
        prErrors.set(
          pr.id,
          `Review posted to PR #${pr.number}, but could not start fix: ${error?.message ?? error}`,
        );
      }
    }

    prSubmitting.delete(pr.id);
    onRedraw();
  }

  function renderPrDiffSection(pr, diffState) {
    const view = diffViewOf(diffState, pr.id);
    const wantComposer = diffState.composer?.pipeline === pr.id ? diffState.composer : null;
    const wantComposerKey = wantComposer
      ? `diff-comment:${pr.id}:${wantComposer.path}:${wantComposer.line}:${wantComposer.side}`
      : null;
    const haveComposerKey =
      view.cachedEl?.querySelector(".reviews-pr-diff-composer textarea")?.dataset.focusKey ?? null;
    if (
      view.cachedEl &&
      view.cachedLoading === view.loading &&
      view.cachedError === view.error &&
      view.cachedDetail === view.detail &&
      wantComposerKey === haveComposerKey
    ) {
      if (!view.highlighted && view.highlightPending === 0) {
        highlightDiffView(view, view.cachedEl, view.cachedEl);
      }

      return view.cachedEl;
    }

    const sec = el("section", "runs-detail-section work-diff-section");
    const head = el("div", "hub-roster-head");
    head.append(el("div", "hub-subhead", `PR #${pr.number} Diff`));
    if (view.detail?.baseRef && view.detail?.headRef) {
      head.append(el("span", "meta", `${view.detail.headRef} → ${view.detail.baseRef}`));
    }

    sec.append(head);

    const cacheSection = (highlighted) => {
      view.cachedEl = sec;
      view.cachedDetail = view.detail;
      view.cachedLoading = view.loading;
      view.cachedError = view.error;
      view.highlighted = highlighted;
      view.highlightPending = 0;
    };

    if (view.loading) {
      sec.append(el("p", "hub-insp-hint", "Loading PR diff from GitHub…"));
      cacheSection(true);

      return sec;
    }

    if (view.error) {
      sec.append(el("div", "hub-banner tone-error", `Could not load PR diff: ${view.error}`));
      cacheSection(true);

      return sec;
    }

    const moved = movedSinceReview(view.detail);
    if (moved) sec.append(el("div", "hub-banner tone-warn", moved));
    const files = parsedDiffFor(view.detail);
    if (files.length === 0) {
      sec.append(el("p", "hub-insp-hint", "No changed files in this PR diff."));
      cacheSection(true);

      return sec;
    }

    sec.append(
      el(
        "p",
        "hub-insp-hint",
        "Click any diff line number to attach a manual inline comment to this GitHub review.",
      ),
    );

    const INITIAL_LINE_BUDGET = 800;
    const FILE_LINE_CAP = 300;
    let remainingBudget = INITIAL_LINE_BUDGET;
    let activeComposerEl = null;

    function closeComposerInPlace() {
      if (activeComposerEl) {
        activeComposerEl.remove();
        activeComposerEl = null;
      }
      diffState.composer = null;
    }

    function buildComposerEl(path, lineNum, side) {
      const comp = el("div", "reviews-pr-diff-composer");
      const area = el("textarea", "field");
      area.rows = 2;
      area.dataset.focusKey = `diff-comment:${pr.id}:${path}:${lineNum}:${side}`;
      area.placeholder = `Comment on ${path}:${lineNum} (${sideLabel(side)})…`;
      area.value = diffState.composer?.text ?? "";
      const compActs = el("div", "plan-gate-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", closeComposerInPlace);
      const addBtn = el("button", "button primary", "Add Comment");
      addBtn.type = "button";
      addBtn.disabled = !area.value.trim();
      const submitComment = () => {
        if (!diffState.draftsLoaded) {
          showToast(
            diffState.draftsError
              ? "Retry loading saved PR comments before adding a new one."
              : "Waiting for saved PR comments to finish loading…",
          );

          return;
        }

        const body = (diffState.composer?.text ?? area.value).trim();
        if (!body) return;

        const commit = shownCommit(view.detail);
        const next = [
          ...diffState.draftComments,
          { path, line: lineNum, side, body, ...(commit ? { commit } : {}) },
        ];
        closeComposerInPlace();
        void persistPrDraftComments(pr.number, next);
      };
      addBtn.addEventListener("click", submitComment);
      area.addEventListener("input", () => {
        if (diffState.composer) diffState.composer.text = area.value;
        addBtn.disabled = !area.value.trim();
      });
      area.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          if (holdsComment(diffState)) return;

          closeComposerInPlace();
        } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
          event.preventDefault();
          submitComment();
        }
      });
      queueMicrotask(() => focusUnlessTyping(area));
      compActs.append(cancelBtn, addBtn);
      comp.append(area, compActs);

      return comp;
    }

    function buildLineRow(filePath, line) {
      const isDel = line.kind === "del";
      const lineNum = isDel ? line.old : line.new;
      const side = isDel ? "LEFT" : "RIGHT";
      const row = el("div", `changes-line ${line.kind}`);
      let oldCell;
      if (isDel && line.old !== null) {
        oldCell = el("button", "changes-number new", String(line.old));
        oldCell.type = "button";
        oldCell.title = `Add PR comment on ${filePath}:${line.old} (LEFT)`;
        oldCell.dataset.commentPath = filePath;
        oldCell.dataset.commentLine = String(line.old);
        oldCell.dataset.commentSide = "LEFT";
      } else {
        oldCell = el("span", "changes-number", line.old === null ? "" : String(line.old));
      }

      let newCell;
      if (!isDel && line.new !== null) {
        newCell = el("button", "changes-number new", String(line.new));
        newCell.type = "button";
        newCell.title = `Add PR comment on ${filePath}:${line.new} (RIGHT)`;
        newCell.dataset.commentPath = filePath;
        newCell.dataset.commentLine = String(line.new);
        newCell.dataset.commentSide = "RIGHT";
      } else {
        newCell = el("span", "changes-number", line.new === null ? "" : String(line.new));
      }

      const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
      row.append(
        oldCell,
        newCell,
        el("span", "changes-sign", prefix),
        renderDiffText(line.text, null, languageForPath(filePath)),
      );

      return { row, lineNum, side };
    }

    function appendHunks(fileBox, file, startIndex, maxLines) {
      const flat = [];
      for (const hunk of file.hunks) {
        flat.push({ kind: "hunk", header: hunk.header });
        for (const line of hunk.lines) flat.push({ kind: "line", line });
      }

      let drawnLines = 0;
      let idx = startIndex;
      let currentHunk = null;
      while (idx < flat.length && drawnLines < maxLines) {
        const entry = flat[idx];
        idx += 1;
        if (entry.kind === "hunk") {
          currentHunk = el("div", "changes-hunk-block");
          const hunkHead = el("div", "changes-hunk");
          hunkHead.append(el("span", "changes-hunk-header", entry.header));
          currentHunk.append(hunkHead);
          fileBox.append(currentHunk);
          continue;
        }

        if (!currentHunk) {
          currentHunk = el("div", "changes-hunk-block");
          fileBox.append(currentHunk);
        }

        const { row, lineNum, side } = buildLineRow(file.path, entry.line);
        currentHunk.append(row);
        drawnLines += 1;
        if (
          diffState.composer &&
          diffState.composer.pipeline === pr.id &&
          diffState.composer.path === file.path &&
          diffState.composer.line === lineNum &&
          diffState.composer.side === side
        ) {
          activeComposerEl = buildComposerEl(file.path, lineNum, side);
          currentHunk.append(activeComposerEl);
        }
      }

      const hiddenLines = flat.slice(idx).filter((entry) => entry.kind === "line").length;
      if (hiddenLines > 0) {
        const moreBtn = el(
          "button",
          "button changes-more",
          `Show remaining ${hiddenLines} line${hiddenLines === 1 ? "" : "s"}`,
        );
        moreBtn.type = "button";
        moreBtn.addEventListener("click", () => {
          view.expandedFiles.add(file.path);
          moreBtn.remove();
          appendHunks(fileBox, file, idx, Number.POSITIVE_INFINITY);
          view.highlighted = false;
          highlightDiffView(view, fileBox, sec);
        });
        fileBox.append(moreBtn);
      }

      return drawnLines;
    }

    sec.addEventListener("click", (event) => {
      const btn = event.target.closest("button[data-comment-path]");
      if (!btn || !sec.contains(btn)) return;

      if (!diffState.draftsLoaded) {
        showToast(
          diffState.draftsError
            ? "Retry loading saved PR comments before adding a new one."
            : "Waiting for saved PR comments to finish loading…",
        );

        return;
      }

      if (holdsComment(diffState)) return;

      const path = btn.dataset.commentPath;
      const lineNum = Number(btn.dataset.commentLine);
      const side = btn.dataset.commentSide;
      if (!path || !Number.isFinite(lineNum) || !side) return;

      closeComposerInPlace();
      diffState.composer = { pipeline: pr.id, path, line: lineNum, side, text: "" };
      const row = btn.closest(".changes-line");
      if (row) {
        activeComposerEl = buildComposerEl(path, lineNum, side);
        row.after(activeComposerEl);
      }
    });

    for (const file of files) {
      const fileBox = el("div", "changes-file");
      const fileHead = el("header", "changes-file-head");
      fileHead.append(
        el("span", "changes-path", file.path),
        el("span", "changes-stats", `+${file.added} -${file.removed}`),
      );
      fileBox.append(fileHead);
      const forceExpanded =
        view.expandedFiles.has(file.path) ||
        (diffState.composer?.pipeline === pr.id && diffState.composer?.path === file.path);
      if (forceExpanded) {
        appendHunks(fileBox, file, 0, Number.POSITIVE_INFINITY);
      } else {
        const fileBudget = remainingBudget > 0 ? Math.min(FILE_LINE_CAP, remainingBudget) : 0;
        if (fileBudget === 0) {
          const totalLines = file.hunks.reduce((sum, h) => sum + h.lines.length, 0);
          const expandBtn = el(
            "button",
            "button changes-more",
            `Show diff (${totalLines} line${totalLines === 1 ? "" : "s"})`,
          );
          expandBtn.type = "button";
          expandBtn.addEventListener("click", () => {
            view.expandedFiles.add(file.path);
            expandBtn.remove();
            appendHunks(fileBox, file, 0, Number.POSITIVE_INFINITY);
            view.highlighted = false;
            highlightDiffView(view, fileBox, sec);
          });
          fileBox.append(expandBtn);
        } else {
          const drawn = appendHunks(fileBox, file, 0, fileBudget);
          remainingBudget = Math.max(0, remainingBudget - drawn);
        }
      }

      sec.append(fileBox);
    }

    cacheSection(false);
    highlightDiffView(view, sec, sec);

    return sec;
  }

  function renderManualCommentsSection(pr, diffState, submitting, submitError) {
    if (diffState.draftComments.length === 0 && !diffState.draftsError) return null;

    const sec = el("section", "runs-detail-section work-findings-section");
    const draftsHead = el("div", "work-section-head");
    const titleGroup = el("div", "work-section-title-group");
    titleGroup.append(
      el("div", "hub-subhead", "Manual PR Diff Comments"),
      el("span", "work-count-pill", String(diffState.draftComments.length)),
    );
    draftsHead.append(titleGroup);
    sec.append(draftsHead);

    if (diffState.draftsError) {
      const errBanner = el("div", "hub-banner tone-error");
      errBanner.append(
        el(
          "span",
          "",
          submitError === diffState.draftsError
            ? "Could not load saved manual comments."
            : diffState.draftsError,
        ),
      );
      const retryBtn = el("button", "button", "Retry");
      retryBtn.type = "button";
      retryBtn.addEventListener("click", () => {
        diffState.draftsError = null;
        prErrors.delete(pr.id);
        void loadPrDiffAndDrafts(pr);
      });
      errBanner.append(retryBtn);
      sec.append(errBanner);
      if (diffState.draftComments.length === 0) return sec;
    }

    const list = el("div", "runs-findings-list work-findings-list");
    diffState.draftComments.forEach((c, idx) => {
      const isEditing = diffState.editingCommentIdx === idx;
      const card = el("article", "runs-finding-card work-pr-comment-card");
      const head = el("div", "runs-finding-head");
      const meta = el("div", "runs-finding-meta");
      meta.append(
        el("span", "runs-finding-where", `${c.path}:${c.line}`),
        el("span", "work-verdict-pill tone-muted", sideLabel(c.side)),
      );
      const actions = el("div", "runs-finding-actions");
      if (!isEditing) {
        const editBtn = el("button", "button work-finding-btn", "Edit");
        editBtn.type = "button";
        editBtn.disabled = submitting;
        editBtn.addEventListener("click", () => {
          diffState.editingCommentIdx = idx;
          diffState.editingCommentText = c.body;
          onRedraw();
        });
        actions.append(editBtn);
      }

      const delBtn = el("button", "button work-finding-btn", "Remove");
      delBtn.type = "button";
      delBtn.disabled = submitting;
      delBtn.addEventListener("click", () => {
        if (diffState.editingCommentIdx === idx) {
          diffState.editingCommentIdx = null;
          diffState.editingCommentText = null;
        } else if (diffState.editingCommentIdx !== null && idx < diffState.editingCommentIdx) {
          diffState.editingCommentIdx -= 1;
        }
        const next = diffState.draftComments.filter((_, i) => i !== idx);
        void persistPrDraftComments(pr.number, next);
      });
      actions.append(delBtn);
      head.append(meta, actions);

      const body = el("div", "runs-finding-body");
      if (isEditing) {
        const editor = el("div", "work-finding-editor");
        const area = el("textarea", "field");
        area.rows = 3;
        area.dataset.focusKey = `manual-comment-edit:${pr.number}:${idx}`;
        area.value = diffState.editingCommentText ?? c.body;
        const saveEdit = () => {
          const text = area.value.trim();
          if (!text) return;

          diffState.editingCommentIdx = null;
          diffState.editingCommentText = null;
          const next = diffState.draftComments.map((item, i) =>
            i === idx ? { ...item, body: text } : item,
          );
          void persistPrDraftComments(pr.number, next);
        };
        const editActs = el("div", "plan-gate-actions");
        const cancelBtn = el("button", "button", "Cancel");
        cancelBtn.type = "button";
        cancelBtn.addEventListener("click", () => {
          diffState.editingCommentIdx = null;
          diffState.editingCommentText = null;
          onRedraw();
        });
        const saveBtn = el("button", "button primary", "Save");
        saveBtn.type = "button";
        saveBtn.disabled = !area.value.trim();
        saveBtn.addEventListener("click", saveEdit);
        area.addEventListener("input", () => {
          diffState.editingCommentText = area.value;
          saveBtn.disabled = !area.value.trim();
        });
        area.addEventListener("keydown", (event) => {
          if (isComposing(event)) return;
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            diffState.editingCommentIdx = null;
            diffState.editingCommentText = null;
            onRedraw();
          } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
            event.preventDefault();
            saveEdit();
          }
        });
        queueMicrotask(() => focusUnlessTyping(area));
        editActs.append(cancelBtn, saveBtn);
        editor.append(area, editActs);
        body.append(editor);
      } else {
        body.append(markdownView(c.body, "hub-prose"));
      }

      card.append(head, body);
      list.append(card);
    });
    sec.append(list);

    return sec;
  }

  // Whether anything of review `pr` is kept or written to post: `[kept, written]`, the kept
  // findings and diff comments, and the summary.
  function draftedOf(pr, draft, diffState) {
    const kept = (pr.findings ?? []).filter((f) => draft.included.has(f.id)).length;
    return [kept + diffState.draftComments.length > 0, Boolean(draft.summary?.trim())];
  }

  function signatureFor(pr, { activeTab = "review" } = {}) {
    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const diffView = diffViewOf(diffState, pr.id);
    const hubPr = hubPrOf ? hubPrOf(pr.number) : null;
    const effectiveHeadRef = hubPr?.headRef || diffView.detail?.headRef || pr.headBranch || null;

    return JSON.stringify([
      "pr-review",
      pr.id,
      activeTab,
      pr.status,
      activeTab === "audit" ? pr.stages : (pr.stages?.length ?? 0),
      pr.findings,
      pr.prReviewSubmitted,
      draft.editingFinding,
      draft.editingFinding === null ? [...draft.edits.entries()] : null,
      // What the dock leads with turns on whether anything is kept or written to post.
      draftedOf(pr, draft, diffState),
      diffView.open,
      diffView.loading,
      diffView.error,
      diffState.draftsLoaded,
      diffState.draftsLoading,
      diffState.draftsError,
      diffState.editingCommentIdx,
      diffState.draftComments.map((c) => [c.path, c.line, c.side, c.body]),
      prSubmitting.get(pr.id) ?? null,
      prErrors.get(pr.id) ?? null,
      prPostedUnrecorded.has(pr.id),
      prPendingFix.has(pr.id),
      Boolean(hubPr?.isFork),
      effectiveHeadRef,
    ]);
  }

  function jumpToFindingLocation(path, line, diffSection) {
    if (diffSection && path) {
      const fileBoxes = diffSection.querySelectorAll(".changes-file");
      for (const box of fileBoxes) {
        const headerPath = box.querySelector(".changes-path")?.textContent;
        if (headerPath !== path) continue;

        if (line) {
          const lineSel = `button.changes-number[data-comment-line="${CSS.escape(String(line))}"]`;
          let lineBtn =
            box.querySelector(`${lineSel}[data-comment-side="RIGHT"]`) ??
            box.querySelector(lineSel);
          if (!lineBtn) {
            const moreBtn = box.querySelector("button.changes-more");
            if (moreBtn) {
              moreBtn.click();
              lineBtn =
                box.querySelector(`${lineSel}[data-comment-side="RIGHT"]`) ??
                box.querySelector(lineSel);
            }
          }

          if (lineBtn) {
            lineBtn.scrollIntoView({ behavior: "smooth", block: "center" });
            lineBtn.focus();
            return;
          }
        }

        box.scrollIntoView({ behavior: "smooth", block: "start" });

        return;
      }
    }
    openFileAtLine(path, line ?? null);
  }

  // `ready` is what the Review stage says of the pull request while it is an open draft, and
  // the way to mark it ready (hub-view.js, `draftReviewStep`); null otherwise.
  function build(pr, { activeTab = "review", onTabChange, auditSections = [], ready = null } = {}) {
    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const diffView = diffViewOf(diffState, pr.id);
    const submitMode = prSubmitting.get(pr.id) ?? null;
    const submitting = submitMode !== null;
    const submitError = prErrors.get(pr.id) ?? null;
    const hubPr = hubPrOf ? hubPrOf(pr.number) : null;
    const effectiveHeadRef = hubPr?.headRef || diffView.detail?.headRef || pr.headBranch || null;
    const effectiveBaseRef = hubPr?.baseRef || diffView.detail?.baseRef || pr.baseBranch || null;
    const canFixPr = Boolean(
      onPostAndFixPr && !hubPr?.isFork && effectiveHeadRef && pr.status === "completed",
    );

    // Eagerly load the PR diff (when open) and saved manual draft comments so counts are always
    // truthful and never submit unseen drafts from prior sessions.
    if (
      (diffView.open && !diffView.detail && !diffView.loading && !diffView.error) ||
      (!diffState.draftsLoaded && !diffState.draftsLoading && !diffState.draftsError)
    ) {
      queueMicrotask(() => void loadPrDiffAndDrafts(pr));
    }

    const audit = activeTab === "audit";
    const tools = [
      iconButton("activity", "Reviewers", () => onTabChange(audit ? "review" : "audit"), {
        key: `pr-audit:${pr.id}`,
        pressed: audit,
      }),
    ];
    const reviewing = pr.status === "running";
    const agents = [...new Set((pr.stages ?? []).map((stage) => stage.agent))];
    if (audit) {
      const tone = { running: "work", failed: "fail", completed: "done" }[pr.status] ?? "rest";
      const title = reviewing ? "Reviewing" : pr.status === "completed" ? "Reviewed" : "Stopped";
      const head = hero({ tone, icon: "shieldCheck", title, sub: agents, busy: reviewing });

      return { head, tools, acts: [], more: [], sections: auditSections };
    }

    tools.push(
      iconButton("diff", "The diff", () => void togglePrDiff(pr), {
        key: `pr-diff:${pr.id}`,
        pressed: diffView.open,
      }),
    );

    const sections = [];
    let diffSectionEl = null;
    if (submitError) sections.push(el("div", "hub-banner tone-error", submitError));
    const partly = partlyRead(pr.diffLeftOut);
    if (partly) {
      const banner = el("div", "hub-banner tone-warn", partly.text);
      banner.title = partly.all;
      sections.push(banner);
    }

    if (diffView.open) {
      diffSectionEl = renderPrDiffSection(pr, diffState);
      sections.push(diffSectionEl);
    }

    const findings = pr.findings ?? [];
    const includedFindingsCount = () => findings.filter((f) => draft.included.has(f.id)).length;
    const totalToPostCount = () => includedFindingsCount() + diffState.draftComments.length;

    const countEl = el("span", "num");
    const past = pr.prReviewSubmitted;
    const posted = postedReviewLine(past);
    const head = hero({
      tone: "you",
      icon: "shieldCheck",
      title: "Review",
      sub: [reviewing ? "Agents are still reading" : null, countEl, posted],
      busy: reviewing,
    });
    const includedFindingsPill = el("span", "work-verdict-pill tone-muted");
    let toggleAllBtn = null;
    let postOnlyBtnEl = null;
    let postBtnEl = null;
    let postBtnLabelEl = null;

    // What was kept or written when the dock was drawn: once that changes, what leads may too.
    let drawnDrafted = null;
    const syncSubmitState = () => {
      const drafted = JSON.stringify(draftedOf(pr, draft, diffState));
      if (drawnDrafted !== null && drafted !== drawnDrafted) {
        drawnDrafted = drafted;
        queueMicrotask(onRedraw);
      }

      const nFind = includedFindingsCount();
      includedFindingsPill.textContent = `${nFind} of ${findings.length} included`;
      const total = totalToPostCount();
      countEl.textContent = total === 1 ? "1 comment" : `${total} comments`;
      if (toggleAllBtn) {
        toggleAllBtn.textContent = nFind === findings.length ? "Deselect all" : "Select all";
      }

      draft.verdict = autoPrVerdict(pr.status, total);
      const pendingFix = prPendingFix.has(pr.id);
      const vMeta = pendingFix
        ? { label: "Review posted · Fix pending", tone: "attention" }
        : pr.prReviewSubmitted
          ? { label: "Review posted", tone: "done" }
          : verdictMeta(draft.verdict);
      const verdictEl = head.querySelector(".hub-pane-title");
      verdictEl.textContent = vMeta.label;
      verdictEl.title = vMeta.label;
      head.className = `${head.className.replace(/tone-\S+/, "")} tone-${reviewing ? "work" : "you"}`;
      const unrecorded = prPostedUnrecorded.has(pr.id);
      const alreadySubmitted = Boolean(pr.prReviewSubmitted);
      const showFixOnly = !pendingFix && alreadySubmitted && canFixPr && total > 0 && !unrecorded;
      const showPostAndFix =
        !pendingFix && !alreadySubmitted && canFixPr && total > 0 && !unrecorded;
      const draftsBusy = diffState.draftsLoading;
      if (postOnlyBtnEl) {
        postOnlyBtnEl.hidden = !(showPostAndFix || showFixOnly);
        postOnlyBtnEl.lastChild.textContent = showFixOnly ? "Post again" : "Post only";
        postOnlyBtnEl.disabled = submitting || unrecorded || draftsBusy;
      }

      if (postBtnEl && postBtnLabelEl) {
        const emptyNonCompleted =
          !pendingFix && pr.status !== "completed" && total === 0 && !draft.summary.trim();
        let postLabel = "Post";
        if (submitting) {
          postLabel = submitMode === "retryFix" ? "Starting…" : "Posting…";
        } else if (pendingFix) {
          postLabel = "Retry the fix";
        } else if (unrecorded) {
          postLabel = "Posted";
        } else if (showFixOnly) {
          postLabel = "Fix";
        } else if (showPostAndFix) {
          postLabel = "Post and fix";
        } else if (alreadySubmitted) {
          postLabel = "Post again";
        } else if (pr.status === "completed" && total === 0) {
          postLabel = "Approve";
        }

        postBtnLabelEl.textContent = postLabel;
        postBtnEl.disabled = submitting || unrecorded || draftsBusy || emptyNonCompleted;
        postBtnEl.title = draftsBusy
          ? "Loading saved PR comments…"
          : emptyNonCompleted
            ? "Keep at least one comment or write a summary before posting."
            : `${postLabel}: review of #${pr.number} on GitHub`;
      }
    };

    const findSec = el("section", "runs-detail-section work-findings-section");
    const findHead = el("div", "work-section-head");
    const findTitleGroup = el("div", "work-section-title-group");
    findTitleGroup.append(
      el("div", "hub-subhead", "Agent Findings"),
      el("span", "work-count-pill", String(findings.length)),
    );
    findHead.append(findTitleGroup);
    if (findings.length > 0) {
      const findControls = el("div", "work-findings-stats");
      findControls.append(includedFindingsPill);
      if (findings.length > 1) {
        toggleAllBtn = el(
          "button",
          "button work-finding-btn",
          includedFindingsCount() === findings.length ? "Deselect all" : "Select all",
        );
        toggleAllBtn.type = "button";
        toggleAllBtn.disabled = submitting;
        toggleAllBtn.addEventListener("click", () => {
          const selectAll = includedFindingsCount() < findings.length;
          for (const f of findings) {
            if (selectAll) draft.included.add(f.id);
            else draft.included.delete(f.id);
          }
          onRedraw();
        });
        findControls.append(toggleAllBtn);
      }

      findHead.append(findControls);
    }

    findSec.append(findHead);

    if (findings.length === 0) {
      findSec.append(el("p", "empty work-empty-inline", noFindingsText(pr.status)));
    } else {
      const list = el("div", "runs-findings-list work-findings-list");
      for (const f of findings) {
        const hasLine = Boolean(f.path && f.line && f.line >= 1);
        const included = draft.included.has(f.id);
        const isEditing = draft.editingFinding === f.id;
        const isEdited = draft.edits.has(f.id);
        const card = el(
          "article",
          `runs-finding-card work-pr-finding-card${included ? "" : " is-excluded"}`,
        );

        const head = el("div", "runs-finding-head");
        const meta = el("div", "runs-finding-meta");
        const cb = postilCheckbox({
          checked: included,
          disabled: submitting,
          ariaLabel: `Include finding ${f.id}`,
          onChange: (checked) => {
            if (checked) draft.included.add(f.id);
            else draft.included.delete(f.id);
            card.classList.toggle("is-excluded", !checked);
            syncSubmitState();
          },
        });
        meta.append(cb, el("span", "run-id work-finding-id", f.id));

        if (f.path) {
          const whereLabel = hasLine ? `${f.path}:${f.line}` : f.path;
          const placeBtn = el("button", "runs-finding-where is-link", whereLabel);
          placeBtn.type = "button";
          placeBtn.title = `Jump to ${whereLabel}`;
          placeBtn.addEventListener("click", () =>
            jumpToFindingLocation(f.path, f.line ?? null, diffSectionEl),
          );
          meta.append(placeBtn);
        } else {
          meta.append(el("span", "work-verdict-pill tone-muted", "Summary comment"));
        }

        if (f.memory) {
          meta.append(el("span", "work-verdict-pill tone-muted", f.memory));
        }

        if (isEdited) {
          meta.append(el("span", "work-verdict-pill tone-accent", "Edited"));
        }

        const findingActions = el("div", "runs-finding-actions");
        const originalText = f.fix ? `${f.text}\n\nSuggested fix: ${f.fix}` : f.text;
        const currentText = draft.edits.get(f.id) ?? originalText;
        if (!isEditing) {
          const editBtn = el("button", "button work-finding-btn", "Edit");
          editBtn.type = "button";
          editBtn.disabled = submitting;
          editBtn.addEventListener("click", () => {
            draft.editingFinding = f.id;
            draft.editingFindingText = currentText;
            onRedraw();
          });
          findingActions.append(editBtn);
        }

        head.append(meta);
        if (findingActions.childNodes.length > 0) head.append(findingActions);

        const body = el("div", "runs-finding-body");
        if (isEditing) {
          const editor = el("div", "work-finding-editor");
          const area = el("textarea", "field");
          area.rows = 4;
          area.dataset.focusKey = `finding-edit:${pr.id}:${f.id}`;
          area.value = draft.editingFindingText ?? currentText;
          const commitEdit = () => {
            const val = area.value;
            if (!val.trim()) return;

            if (val === originalText) draft.edits.delete(f.id);
            else draft.edits.set(f.id, val);

            draft.editingFinding = null;
            draft.editingFindingText = null;
            onRedraw();
          };
          const editActs = el("div", "plan-gate-actions");
          if (isEdited) {
            const resetBtn = el("button", "button", "Reset");
            resetBtn.type = "button";
            resetBtn.addEventListener("click", () => {
              draft.edits.delete(f.id);
              draft.editingFinding = null;
              draft.editingFindingText = null;
              onRedraw();
            });
            editActs.append(resetBtn);
          }

          const cancelBtn = el("button", "button", "Cancel");
          cancelBtn.type = "button";
          cancelBtn.addEventListener("click", () => {
            draft.editingFinding = null;
            draft.editingFindingText = null;
            onRedraw();
          });
          const saveBtn = el("button", "button primary", "Save");
          saveBtn.type = "button";
          saveBtn.disabled = !area.value.trim();
          saveBtn.addEventListener("click", commitEdit);
          area.addEventListener("input", () => {
            draft.editingFindingText = area.value;
            saveBtn.disabled = !area.value.trim();
          });
          area.addEventListener("keydown", (event) => {
            if (isComposing(event)) return;
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              draft.editingFinding = null;
              draft.editingFindingText = null;
              onRedraw();
            } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
              event.preventDefault();
              commitEdit();
            }
          });
          queueMicrotask(() => focusUnlessTyping(area));
          editActs.append(cancelBtn, saveBtn);
          editor.append(area, editActs);
          body.append(editor);
        } else {
          body.append(markdownView(currentText, "hub-prose"));
        }

        card.append(head, body);
        list.append(card);
      }
      findSec.append(list);
    }

    sections.push(findSec);

    // Always render manual PR diff comments outside the collapsible diff so saved comments are
    // never hidden before submission.
    const manualSec = renderManualCommentsSection(pr, diffState, submitting, submitError);
    if (manualSec) sections.push(manualSec);

    postOnlyBtnEl = pill("Post only", () => void submitPrReview(pr, { fixAfter: false }), {
      key: `pr-post-only:${pr.id}`,
    });
    const dock = prReviewDock({
      posted: Boolean(pr.prReviewSubmitted),
      unrecorded: prPostedUnrecorded.has(pr.id),
      pendingFix: prPendingFix.has(pr.id),
      canFix: canFixPr && totalToPostCount() > 0,
      drafted: totalToPostCount() > 0 || Boolean(draft.summary.trim()),
      ready,
    });
    const postLeads = dock.post === "main";
    postBtnEl = pill("Post", null, {
      main: postLeads,
      tone: postLeads ? "cyan" : null,
      icon: "arrowUp",
      key: `pr-post:${pr.id}`,
    });
    if (postLeads) postBtnEl.classList.add("dock-main");
    // Mark ready, as the pull request's Checks side offers it (hub-stages.js, `markReadyPill`).
    let readyBtnEl = null;
    if (dock.ready) {
      readyBtnEl = markReadyPill({
        standing: ready.standing,
        main: dock.ready === "main",
        checksRan: Boolean(ready.checksRan),
        key: `pr-ready:${pr.id}`,
        armKey: confirmOf.reviewMarkReady(pr.id),
        disabled: submitting,
        run: () => ready.markReady(readyBtnEl),
      });
    }

    postBtnLabelEl = postBtnEl.lastChild;
    postBtnEl.addEventListener("click", () => {
      if (prPendingFix.has(pr.id)) {
        void retryPendingFix(pr);

        return;
      }

      if (pr.prReviewSubmitted && canFixPr && totalToPostCount() > 0) {
        void startFixOnly(pr, { headRef: effectiveHeadRef, baseRef: effectiveBaseRef });

        return;
      }

      const fixAfter = canFixPr && totalToPostCount() > 0 && !prPostedUnrecorded.has(pr.id);
      void submitPrReview(pr, {
        fixAfter,
        headRef: effectiveHeadRef,
        baseRef: effectiveBaseRef,
      });
    });

    drawnDrafted = JSON.stringify(draftedOf(pr, draft, diffState));
    syncSubmitState();
    const say = {
      key: `pr-summary:${pr.id}`,
      focusKey: `pr-summary:${pr.number}`,
      placeholder: "Say something with the review",
      label: "Overall review summary",
      value: draft.summary,
      disabled: submitting,
      write(text) {
        draft.summary = text;
        syncSubmitState();
      },
      send: null,
    };
    const readyLeads = readyBtnEl?.classList.contains("dock-main") ?? false;
    const acts = [
      ...(readyBtnEl && !readyLeads ? [readyBtnEl] : []),
      ...(dock.post === "more" ? [] : [postOnlyBtnEl, postBtnEl]),
      ...(readyLeads ? [readyBtnEl] : []),
    ];
    const more = dock.post === "more" ? [postBtnEl] : [];
    const postedNow = Boolean(pr.prReviewSubmitted) || prPostedUnrecorded.has(pr.id);
    const focusMain = postedNow && prFocusAfterPost.delete(pr.id);

    // `next`: nothing here leads, so the dock's Next goes last.
    return { head, tools, acts, more, say, sections, next: dock.next, focusMain };
  }

  return {
    signatureFor,
    build,
    forgetGonePrs,
    draftHolder,
    openDiffFor,
  };
}
