// Inline PR Review & Submit inspector for the unified Work view: renders the PR diff with
// clickable line numbers for persisted manual comments, editable/checkable agent findings,
// eligible open margin notes, GitHub verdict selector, and review submission.

import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import {
  el,
  focusUnlessTyping,
  isComposing,
  postilCheckbox,
  showToast,
  uiIcon,
  webUrl,
} from "./dom.js";
import { laneLabel } from "./hub.js";
import { markdownView } from "./markdown-view.js";
import { parsePatch } from "./patch.js";
import {
  draftsLeftAfterPost,
  draftsLeftOut,
  movedSinceReview,
  pruneStale,
  shownCommit,
} from "./reviews-overview.js";
import { isResolved } from "./run.js";

export function prReviewPanel({ state, openFileAtLine, onPrSubmitted, onRedraw }) {
  // Inline PR review draft state keyed by pipeline id.
  const prDrafts = new Map();
  const prSubmitting = new Set();
  const prErrors = new Map();
  // Pipelines whose review was posted but not recorded by the server: posting again would post
  // it twice, so Post stays off for them until the page reloads.
  const prPostedUnrecorded = new Set();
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
      view = { open: false, loading: false, error: null, detail: null, expandedFiles: new Set() };
      st.views.set(id, view);
    }
    return view;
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
  }

  function draftHolder(prPipelines) {
    const posting = prSubmitting.values().next();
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

  async function togglePrDiff(pr) {
    const { number } = pr;
    const st = diffViewOf(prDiffStateFor(number), pr.id);
    if (st.open) {
      st.open = false;
      onRedraw();
      return;
    }
    st.open = true;
    if (!st.detail && !st.loading) {
      st.loading = true;
      st.error = null;
      onRedraw();
      try {
        const query = `number=${encodeURIComponent(number)}&pipeline=${encodeURIComponent(pr.id)}`;
        const drafts = prDiffStateFor(number);
        const [diffRes, draftRes] = await Promise.all([
          fetch(`api/pr/diff?${query}`),
          drafts.draftsLoaded
            ? null
            : fetch(`api/pr/draft-comments?number=${encodeURIComponent(number)}`),
        ]);
        if (!diffRes.ok) throw new Error(await diffRes.text());
        const saved = draftRes ? await savedDraftComments(draftRes) : null;
        st.detail = await diffRes.json();
        if (saved && !drafts.draftsLoaded) {
          drafts.draftComments = saved;
          drafts.draftsLoaded = true;
        }
      } catch (error) {
        st.error = String(error?.message ?? error);
      } finally {
        st.loading = false;
        onRedraw();
      }
    } else {
      onRedraw();
    }
  }

  function holdsComment(diffState) {
    if (!diffState.composer?.text?.trim()) return false;
    showToast("Add or cancel the comment you are writing first.");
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
      showToast(`The draft comments on PR #${number} were not saved: ${error?.message ?? error}`);
    }
  }

  function persistPrDraftComments(number, comments) {
    const st = prDiffStateFor(number);
    st.draftComments = comments;
    onRedraw();
    st.saving = st.saving.then(() => saveDraftComments(number, st));
    return st.saving;
  }

  function clearPosted(draft, number, sent) {
    draft.summary = "";
    const diffState = prDiffs.get(number);
    if (!diffState || sent.length === 0) return;
    void persistPrDraftComments(number, draftsLeftAfterPost(diffState.draftComments, sent));
  }

  function prDraftFor(pr) {
    const findingIds = (pr.findings ?? []).map((f) => f.id);
    let draft = prDrafts.get(pr.id);
    if (!draft) {
      draft = {
        included: new Set(findingIds),
        knownFindings: new Set(findingIds),
        edits: new Map(),
        editingFinding: null,
        verdictTouched: false,
        verdict:
          pr.status === "running" ? "comment" : findingIds.length ? "requestChanges" : "approve",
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
      if (!draft.verdictTouched && pr.status !== "running") {
        draft.verdict = findingIds.length ? "requestChanges" : "approve";
      }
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

  function eligibleNotes() {
    return state.notes.filter(
      (n) =>
        n.target === "lines" &&
        n.intent !== "ask" &&
        !isResolved(n) &&
        n.anchor !== "lost" &&
        n.lines?.end,
    );
  }

  async function postPrReview(pr, draft) {
    const comments = [];
    const generalFindings = [];
    for (const finding of pr.findings ?? []) {
      if (!draft.included.has(finding.id)) continue;
      const customText = draft.edits.get(finding.id);
      let body = customText !== undefined ? customText : finding.text;
      if (customText === undefined && finding.fix) body += `\n\nSuggested fix: ${finding.fix}`;
      if (finding.memory) body += `\n\n_(Team memory: \`${finding.memory}\`)_`;
      if (finding.path && finding.line && finding.line >= 1) {
        comments.push({ path: finding.path, line: finding.line, body });
      } else {
        generalFindings.push(`- **${finding.id}**: ${body}`);
      }
    }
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
    const firstDraft = comments.length;
    for (const { path, line, side, body, commit } of sent) {
      comments.push({ path, line, side: side || "RIGHT", body, ...(commit ? { commit } : {}) });
    }
    for (const note of eligibleNotes()) {
      if (!draft.included.has(note.id)) continue;
      comments.push({ path: note.path, line: note.lines.end, body: note.body });
    }
    let finalBody = draft.summary.trim();
    if (generalFindings.length > 0) {
      const section = `### Additional Findings\n${generalFindings.join("\n")}`;
      finalBody = finalBody ? `${finalBody}\n\n${section}` : section;
    }

    const response = await fetch("api/pr/submit-review", {
      method: "POST",
      body: JSON.stringify({
        pipeline: pr.id,
        number: pr.number,
        verdict: draft.verdict,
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
    onPrSubmitted(`Submitted review to PR #${pr.number} (${detail}).${unposted}`);
  }

  async function submitPrReview(pr) {
    if (prSubmitting.has(pr.id) || prPostedUnrecorded.has(pr.id)) return;
    const draft = prDraftFor(pr);
    prSubmitting.add(pr.id);
    prErrors.delete(pr.id);
    onRedraw();
    try {
      await postPrReview(pr, draft);
    } catch (error) {
      prErrors.set(pr.id, String(error?.message ?? error));
    } finally {
      prSubmitting.delete(pr.id);
      onRedraw();
    }
  }

  function renderPrDiffSection(pr, diffState) {
    const view = diffViewOf(diffState, pr.id);
    const sec = el("section", "runs-detail-section work-diff-section");
    const head = el("div", "hub-roster-head");
    head.append(el("div", "hub-subhead", `PR #${pr.number} Diff`));
    if (view.detail?.baseRef && view.detail?.headRef) {
      head.append(el("span", "meta", `${view.detail.headRef} → ${view.detail.baseRef}`));
    }
    sec.append(head);

    if (view.loading) {
      sec.append(el("p", "hub-insp-hint", "Loading PR diff from GitHub…"));
      return sec;
    }
    if (view.error) {
      sec.append(el("div", "hub-banner tone-error", `Could not load PR diff: ${view.error}`));
      return sec;
    }
    const moved = movedSinceReview(view.detail);
    if (moved) sec.append(el("p", "hub-insp-hint", moved));
    const files = parsedDiffFor(view.detail);
    if (files.length === 0) {
      sec.append(el("p", "hub-insp-hint", "No changed files in this PR diff."));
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
      area.placeholder = `Comment on ${path}:${lineNum} (${side})…`;
      area.value = diffState.composer?.text ?? "";
      area.addEventListener("input", () => {
        if (diffState.composer) diffState.composer.text = area.value;
      });
      area.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          if (holdsComment(diffState)) return;
          closeComposerInPlace();
        }
      });
      queueMicrotask(() => focusUnlessTyping(area));
      const compActs = el("div", "plan-gate-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", closeComposerInPlace);
      const addBtn = el("button", "button primary", "Add Comment");
      addBtn.type = "button";
      addBtn.addEventListener("click", () => {
        const body = (diffState.composer?.text ?? area.value).trim();
        if (!body) return;
        const commit = shownCommit(view.detail);
        const next = [
          ...diffState.draftComments,
          { path, line: lineNum, side, body, ...(commit ? { commit } : {}) },
        ];
        closeComposerInPlace();
        void persistPrDraftComments(pr.number, next);
      });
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
          highlightDiffContainer(fileBox);
        });
        fileBox.append(moreBtn);
      }
      return drawnLines;
    }

    sec.addEventListener("click", (event) => {
      const btn = event.target.closest("button[data-comment-path]");
      if (!btn || !sec.contains(btn)) return;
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
            highlightDiffContainer(fileBox);
          });
          fileBox.append(expandBtn);
        } else {
          const drawn = appendHunks(fileBox, file, 0, fileBudget);
          remainingBudget = Math.max(0, remainingBudget - drawn);
        }
      }
      sec.append(fileBox);
    }
    highlightDiffContainer(sec);

    if (diffState.draftComments.length > 0) {
      const draftsWrap = el("div", "runs-findings-list work-findings-list");
      const draftsHead = el("div", "work-section-head");
      const titleGroup = el("div", "work-section-title-group");
      titleGroup.append(
        el("div", "hub-subhead", "Manual PR Diff Comments"),
        el("span", "work-count-pill", String(diffState.draftComments.length)),
      );
      draftsHead.append(titleGroup);
      draftsWrap.append(draftsHead);
      diffState.draftComments.forEach((c, idx) => {
        const card = el("article", "runs-finding-card work-pr-comment-card");
        const head = el("div", "runs-finding-head");
        const meta = el("div", "runs-finding-meta");
        meta.append(
          el("span", "runs-finding-where", `${c.path}:${c.line}`),
          el("span", "work-verdict-pill tone-muted", c.side || "RIGHT"),
        );
        const actions = el("div", "runs-finding-actions");
        const delBtn = el("button", "button work-finding-btn", "Remove");
        delBtn.type = "button";
        delBtn.addEventListener("click", () => {
          const next = diffState.draftComments.filter((_, i) => i !== idx);
          void persistPrDraftComments(pr.number, next);
        });
        actions.append(delBtn);
        head.append(meta, actions);
        const body = el("div", "runs-finding-body");
        body.append(markdownView(c.body, "hub-prose"));
        card.append(head, body);
        draftsWrap.append(card);
      });
      sec.append(draftsWrap);
    }
    return sec;
  }

  function signatureFor(pr) {
    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const diffView = diffViewOf(diffState, pr.id);
    const lineNotes = eligibleNotes();
    return JSON.stringify([
      "pr-review",
      pr.id,
      pr.status,
      pr.findings,
      pr.prReviewSubmitted,
      lineNotes.map((n) => [n.id, n.path, n.lines?.end, n.body]),
      draft.editingFinding,
      draft.editingFinding === null ? [...draft.edits.entries()] : null,
      diffView.open,
      diffView.loading,
      diffView.error,
      diffState.draftComments.map((c) => [c.path, c.line, c.side, c.body]),
      prSubmitting.has(pr.id),
      prErrors.get(pr.id) ?? null,
      prPostedUnrecorded.has(pr.id),
    ]);
  }

  function build(pr) {
    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const diffView = diffViewOf(diffState, pr.id);
    const submitting = prSubmitting.has(pr.id);
    const submitError = prErrors.get(pr.id) ?? null;
    const lineNotes = eligibleNotes();

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      el("span", `hub-lane-chip lane-${pr.lane}`, `${laneLabel(pr.lane)} Lane`),
      uiIcon("pr", "hub-meta-icon"),
      el("span", "hub-pane-title", `PR #${pr.number} · Review & Submit`),
    );

    const actions = el("div", "runs-detail-actions");
    const diffOpen = diffView.open;
    const diffBtn = el("button", "state-toggle-btn", diffOpen ? "Hide PR Diff" : "View PR Diff");
    diffBtn.type = "button";
    diffBtn.setAttribute("aria-pressed", String(diffOpen));
    diffBtn.addEventListener("click", () => void togglePrDiff(pr));
    actions.append(diffBtn);
    if (webUrl(pr.url)) {
      const ghLink = el("a", "button", "GitHub ↗");
      ghLink.href = webUrl(pr.url);
      ghLink.rel = "noopener noreferrer";
      actions.append(ghLink);
    }

    const sections = [];
    if (diffOpen) sections.push(renderPrDiffSection(pr, diffState));
    if (pr.status === "running") {
      sections.push(
        el(
          "div",
          "hub-banner",
          "This PR review pipeline is still running. Wait for all stages to finish before approving, or post a comment now.",
        ),
      );
    }
    if (pr.prReviewSubmitted) {
      sections.push(
        el(
          "div",
          "hub-banner tone-done",
          `Previously submitted (${pr.prReviewSubmitted.verdict}, ${pr.prReviewSubmitted.commentsCount} comments).`,
        ),
      );
    }

    const findings = pr.findings ?? [];
    const includedFindingsCount = () => findings.filter((f) => draft.included.has(f.id)).length;
    const includedNotesCount = () => lineNotes.filter((n) => draft.included.has(n.id)).length;
    const totalToPostCount = () =>
      includedFindingsCount() + diffState.draftComments.length + includedNotesCount();

    const postCountPill = el("span", "work-count-pill");
    const includedFindingsPill = el("span", "work-verdict-pill tone-muted");
    let toggleAllBtn = null;
    const syncSelectionPills = () => {
      const nFind = includedFindingsCount();
      includedFindingsPill.textContent = `${nFind} of ${findings.length} included`;
      const total = totalToPostCount();
      postCountPill.textContent = total === 1 ? "1 comment included" : `${total} comments included`;
      if (toggleAllBtn) {
        toggleAllBtn.textContent = nFind === findings.length ? "Deselect all" : "Select all";
      }
    };
    syncSelectionPills();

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
      findSec.append(
        el("p", "empty work-empty-inline", "No structured agent findings recorded yet."),
      );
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
            syncSelectionPills();
          },
        });
        meta.append(cb, el("span", "run-id work-finding-id", f.id));

        if (f.path) {
          const whereLabel = hasLine ? `${f.path}:${f.line}` : f.path;
          const placeBtn = el("button", "runs-finding-where is-link", whereLabel);
          placeBtn.type = "button";
          placeBtn.title = `Open ${whereLabel} in Code`;
          placeBtn.addEventListener("click", () => openFileAtLine(f.path, f.line ?? null));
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
        if (!isEditing) {
          const editBtn = el("button", "button work-finding-btn", "Edit");
          editBtn.type = "button";
          editBtn.disabled = submitting;
          editBtn.addEventListener("click", () => {
            draft.editingFinding = f.id;
            onRedraw();
          });
          findingActions.append(editBtn);
        }
        if (f.path) {
          const openBtn = el("button", "button work-finding-btn", "Open");
          openBtn.type = "button";
          openBtn.addEventListener("click", () => openFileAtLine(f.path, f.line ?? null));
          findingActions.append(openBtn);
        }

        head.append(meta);
        if (findingActions.childNodes.length > 0) head.append(findingActions);

        const body = el("div", "runs-finding-body");
        const currentText =
          draft.edits.get(f.id) ?? (f.fix ? `${f.text}\n\nSuggested fix: ${f.fix}` : f.text);
        if (isEditing) {
          const editor = el("div", "work-finding-editor");
          const area = el("textarea", "field");
          area.rows = 4;
          area.dataset.focusKey = `finding-edit:${pr.id}:${f.id}`;
          area.value = currentText;
          area.addEventListener("input", () => {
            draft.edits.set(f.id, area.value);
          });
          area.addEventListener("keydown", (event) => {
            if (isComposing(event)) return;
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              draft.editingFinding = null;
              onRedraw();
            }
          });
          queueMicrotask(() => focusUnlessTyping(area));
          const editActs = el("div", "plan-gate-actions");
          const doneBtn = el("button", "button primary", "Done");
          doneBtn.type = "button";
          doneBtn.addEventListener("click", () => {
            draft.editingFinding = null;
            onRedraw();
          });
          editActs.append(doneBtn);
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

    if (lineNotes.length > 0) {
      const notesSec = el("section", "runs-detail-section work-findings-section");
      const notesHead = el("div", "work-section-head");
      const notesTitleGroup = el("div", "work-section-title-group");
      notesTitleGroup.append(
        el("div", "hub-subhead", "Your Open Margin Notes"),
        el("span", "work-count-pill", String(lineNotes.length)),
      );
      notesHead.append(notesTitleGroup);
      notesSec.append(notesHead);

      const list = el("div", "runs-findings-list work-findings-list");
      for (const n of lineNotes) {
        const included = draft.included.has(n.id);
        const card = el(
          "article",
          `runs-finding-card work-pr-note-card${included ? "" : " is-excluded"}`,
        );
        const head = el("div", "runs-finding-head");
        const meta = el("div", "runs-finding-meta");
        const cb = postilCheckbox({
          checked: included,
          disabled: submitting,
          ariaLabel: `Include note ${n.id}`,
          onChange: (checked) => {
            if (checked) draft.included.add(n.id);
            else draft.included.delete(n.id);
            card.classList.toggle("is-excluded", !checked);
            syncSelectionPills();
          },
        });
        meta.append(
          cb,
          el("span", "run-id work-finding-id", n.id),
          el("span", "runs-finding-where", `${n.path}:${n.lines.end}`),
        );
        head.append(meta);
        const body = el("div", "runs-finding-body");
        body.append(markdownView(n.body, "hub-prose"));
        card.append(head, body);
        list.append(card);
      }
      notesSec.append(list);
      sections.push(notesSec);
    }

    const submitSec = el("section", "runs-detail-section work-pr-submit-card");
    const submitHead = el("div", "work-section-head");
    const submitTitleGroup = el("div", "work-section-title-group");
    submitTitleGroup.append(el("div", "hub-subhead", "Submit GitHub Review"), postCountPill);
    submitHead.append(submitTitleGroup);

    const verdictRow = el("div", "pr-verdict-row");
    verdictRow.append(el("span", "work-field-label", "Verdict"));
    const select = el("select", "select pr-verdict-select");
    select.setAttribute("aria-label", "GitHub review verdict");
    select.disabled = submitting;
    for (const [val, label] of [
      ["comment", "Comment"],
      ["approve", "Approve"],
      ["requestChanges", "Request Changes"],
    ]) {
      const opt = el("option", "", label);
      opt.value = val;
      opt.selected = draft.verdict === val;
      select.append(opt);
    }
    select.addEventListener("change", () => {
      draft.verdict = select.value;
      draft.verdictTouched = true;
    });
    verdictRow.append(select);

    const sumLabel = el("label", "plan-gate-field");
    sumLabel.append(el("span", "work-field-label", "Overall review summary"));
    const sumArea = el("textarea", "field");
    sumArea.dataset.focusKey = `pr-summary:${pr.number}`;
    sumArea.rows = 3;
    sumArea.value = draft.summary;
    sumArea.disabled = submitting;
    sumArea.placeholder = "Optional overall summary posted with the review…";
    sumArea.addEventListener("input", () => {
      draft.summary = sumArea.value;
    });
    sumLabel.append(sumArea);

    const foot = el("div", "work-pr-submit-foot");
    if (submitError) {
      foot.append(el("span", "settings-status failed", submitError));
    }
    const postBtn = el("button", "button primary hub-icon-btn");
    postBtn.type = "button";
    const posted = prPostedUnrecorded.has(pr.id);
    postBtn.disabled = submitting || posted;
    let postLabel = `Post Review to PR #${pr.number}`;
    if (submitting) postLabel = "Posting…";
    else if (posted) postLabel = `Posted to PR #${pr.number}`;
    postBtn.append(el("span", "", postLabel), uiIcon("arrowRight"));
    postBtn.addEventListener("click", () => void submitPrReview(pr));
    foot.append(postBtn);

    submitSec.append(submitHead, verdictRow, sumLabel, foot);
    sections.push(submitSec);

    return { titleGroup, actions, sections };
  }

  return {
    signatureFor,
    build,
    forgetGonePrs,
    draftHolder,
    openDiffFor,
  };
}
