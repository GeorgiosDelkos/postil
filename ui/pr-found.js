// What a review found, on the page of its pull request (pr-brief.js), beside the verdict given
// there. The findings of the open project's reviews are at hand, and another repository's are read.

import { pill } from "./cockpit-parts.js";
import { countText, el, errorText, plainButton } from "./dom.js";
import { fetchJson } from "./hub-load.js";
import { labeledMarkdown, markdownView } from "./markdown-view.js";
import { findingPlace, isPipelineActive } from "./runs-overview.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";

// The reviews whose findings are kept, the last read first to stay.
const READS_KEPT = 12;

// How many findings `pipeline` holds: of another repository's, only the number is told.
const countOf = ({ findings, findingsCount }) => findings?.length ?? findingsCount ?? 0;

// Whether the page of `item`, a pull request, shows what the review `item.pipeline` found. One
// posted is on GitHub, among what was said there.
export function showsFound({ pipeline }) {
  return Boolean(
    pipeline && countOf(pipeline) > 0 && !pipeline.writablePr && !pipeline.prReviewSubmitted,
  );
}

// `filesOf` and `showFile` are as `prConversations` takes them.
export function reviewFindings({ filesOf, showFile, redraw }) {
  // By review. `version` is how far the review had got when it was last read: once it moves on
  // it is read again, and what was read before is shown until then.
  const reads = new Map();

  function readOf(item) {
    const { id, status, activeRunId, findingsCount, findings } = item.pipeline;
    const key = JSON.stringify([item.repoPath, id]);
    if (!reads.has(key)) {
      reads.set(key, { version: null, findings: null, error: null, section: null, drawnFor: null });
      if (reads.size > READS_KEPT) reads.delete(reads.keys().next().value);
    }

    const known = reads.get(key);
    // A version no read has: one under way for the same review is then let go.
    if (findings) return Object.assign(known, { version: "at hand", findings, error: null });

    const version = JSON.stringify([status, activeRunId, findingsCount]);
    if (known.version !== version) {
      Object.assign(known, { version, error: null });
      void read(item, known);
    }

    return known;
  }

  async function read(item, into) {
    const { version } = into;
    const got = { error: null };
    try {
      const all = await fetchJson(`api/pipelines?repo=${encodeURIComponent(item.repoPath)}`);
      const review = all.find(({ id }) => id === item.pipeline.id);
      if (!review) throw new Error(`${item.pipeline.id} is not there any more`);

      got.findings = review.findings ?? [];
    } catch (error) {
      got.error = errorText(error);
    }
    // The review moved on meanwhile: the read begun then says more.
    if (into.version !== version) return;

    Object.assign(into, got);
    redraw();
  }

  // The findings of `item`, folded when the engineer dealt with them already: those of a review
  // posted before it ran again (`settled`). The section stays the same node while it shows the
  // same, so what is selected or open in it stays so.
  function foundSection(item) {
    const known = readOf(item);
    const { files, error } = filesOf(item);
    const isOld = isOfOlderCommit(item);
    const says = headWords(item, known);
    const drawnFor = JSON.stringify([known.findings, known.error, says, isOld, !files, error]);
    if (known.section && known.drawnFor === drawnFor) return known.section;

    const wasOpen = Boolean(known.section?.querySelector(".brief-resolved[open]"));
    const section = el("section", "brief-talk brief-found");
    section.append(sectionHead(says, isOld));
    if (known.error) section.append(errorLine(item, known));

    const findings = known.findings ?? [];
    const settled = findings.filter((finding) => finding.settled);
    section.append(...findings.filter(isNew).map((each) => findingBox(item, each)));
    if (settled.length > 0) {
      const box = el("details", "brief-resolved");
      const head = el(
        "summary",
        "",
        `${countText(settled.length, "finding")} of the review posted before`,
      );
      head.dataset.focusKey = "found-settled";
      box.append(head, ...settled.map((each) => findingBox(item, each)));
      box.open = wasOpen;
      section.append(box);
    }

    Object.assign(known, { section, drawnFor });

    return section;
  }

  const isNew = (finding) => !finding.settled;

  // Whether the pull request moved on after its review began: not known right after a push, whose
  // head the Hub may not have read yet.
  const isOfOlderCommit = ({ pipeline, headOid, settling }) =>
    Boolean(!settling && pipeline.headOid && headOid && pipeline.headOid !== headOid);

  // How many it found, by whom and how far it is. The server's count holds the settled ones too,
  // so it stands only until they are read.
  function headWords({ pipeline }, { findings, error }) {
    const agents = [...new Set((pipeline.stages ?? []).map(({ agent }) => agent).filter(Boolean))];
    const count = findings ? findings.filter(isNew).length : countOf(pipeline);
    const says = [
      countText(count, "finding"),
      agents.join(", "),
      isPipelineActive(pipeline) ? "still at work" : "",
      findings || error ? "" : "reading…",
    ];

    return says.filter(Boolean).join(" · ");
  }

  function sectionHead(says, isOld) {
    const head = el("header", "brief-section-head");
    head.append(
      uiIcon("shieldCheck"),
      el("strong", "", "What the review found"),
      el("span", "brief-quiet", says),
    );
    if (isOld) head.append(el("span", "tone-attention", "on an earlier commit"));

    return head;
  }

  function errorLine(item, known) {
    const line = el("div", "brief-says");
    const again = pill(
      "Try again",
      () => {
        known.error = null;
        void read(item, known);
        redraw();
      },
      { icon: "refresh", key: "found-retry" },
    );
    line.append(el("span", "", `What it found could not be read: ${known.error}`), again);

    return line;
  }

  // One finding: where it is, what is wrong and the fix proposed. A judge that only reads leaves
  // no word on a finding: what it rejects is taken away (`StageKind::ReviewJudge`,
  // src/run/pipeline.rs). A path the words name is no button, as the repository may not be
  // the open one.
  function findingBox(item, finding) {
    const { id, text, fix } = finding;
    const box = el("article", "brief-thread");
    const head = el("div", "brief-comment-head");
    head.append(el("strong", "", id), placeOf(item, finding));

    const body = el("div", "brief-comment");
    body.append(head, markdownView(text, "md-small", { files: false }));
    if (fix?.trim())
      body.append(labeledMarkdown("Suggested fix", fix, "md-small", { files: false }));
    box.append(body);

    return box;
  }

  // The place of a finding, which a click opens in the changes below when they hold its file.
  function placeOf(item, finding) {
    const { path, line } = finding;
    const says = written(findingPlace(finding));
    const isShown = path && filesOf(item).files?.some((file) => file.path === path);
    if (!isShown) return el("span", "brief-path is-missing", says);

    const open = plainButton("brief-path", says);
    open.dataset.focusKey = `found:${finding.id}`;
    open.title = `Show the changes of ${written(path)}`;
    open.addEventListener("click", () => showFile(item, path, line ? { line } : null));

    return open;
  }

  return { foundSection };
}
