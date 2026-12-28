// What a review made in another repository found, on the page of its pull request (pr-brief.js):
// the open project's findings are in its Work view, which holds no other repository's.

import { pill } from "./cockpit-parts.js";
import { countText, el, errorText, plainButton } from "./dom.js";
import { fetchJson } from "./hub-load.js";
import { labeledMarkdown, markdownView } from "./markdown-view.js";
import { findingPlace, isPipelineActive } from "./runs-overview.js";
import { isOpenFinding } from "./runs-view-findings.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";

// The reviews whose findings are kept, the last read first to stay.
const READS_KEPT = 12;

// Whether the page of `item`, a pull request, shows what the review `item.pipeline` found. One
// posted is on GitHub, among what was said there.
export function showsFound({ pipeline }) {
  return Boolean(
    pipeline?.findingsCount > 0 && !pipeline.writablePr && !pipeline.prReviewSubmitted,
  );
}

// `filesOf` and `showFile` are as `prConversations` takes them.
export function reviewFindings({ filesOf, showFile, redraw }) {
  // By review and how far it got: `{ findings, error }`, both null while they are read.
  const reads = new Map();

  function readOf(item) {
    const { id, status, activeRunId, findingsCount } = item.pipeline;
    const key = JSON.stringify([item.repoPath, id, status, activeRunId, findingsCount]);
    if (!reads.has(key)) {
      reads.set(key, { findings: null, error: null, section: null, drawnFor: null });
      if (reads.size > READS_KEPT) reads.delete(reads.keys().next().value);
      void read(item, reads.get(key));
    }

    return reads.get(key);
  }

  async function read(item, into) {
    try {
      const all = await fetchJson(`api/pipelines?repo=${encodeURIComponent(item.repoPath)}`);
      const review = all.find(({ id }) => id === item.pipeline.id);
      if (!review) throw new Error(`${item.pipeline.id} is not there any more`);

      into.findings = review.findings ?? [];
    } catch (error) {
      into.error = errorText(error);
    }

    redraw();
  }

  // The findings of `item`, those that still wait first and the settled ones folded. The section
  // stays the same node while it shows the same, so what is selected or open in it stays so.
  function foundSection(item) {
    const known = readOf(item);
    const { files, error } = filesOf(item);
    const isOld = isOfOlderCommit(item);
    const drawnFor = JSON.stringify([Boolean(known.findings), known.error, isOld, !files, error]);
    if (known.section && known.drawnFor === drawnFor) return known.section;

    const wasOpen = Boolean(known.section?.querySelector("details[open]"));
    const section = el("section", "brief-talk brief-found");
    section.append(sectionHead(item, known, isOld));
    if (known.error) section.append(errorLine(item, known));

    const findings = known.findings ?? [];
    const settled = findings.filter((finding) => !isOpenFinding(finding));
    section.append(...findings.filter(isOpenFinding).map((each) => findingBox(item, each)));
    if (settled.length > 0) {
      const box = el("details", "brief-resolved");
      const head = el(
        "summary",
        "",
        `${countText(settled.length, "finding")} settled by the judge`,
      );
      head.dataset.focusKey = "found-settled";
      box.append(head, ...settled.map((each) => findingBox(item, each)));
      box.open = wasOpen;
      section.append(box);
    }

    Object.assign(known, { section, drawnFor });

    return section;
  }

  // Whether the pull request moved on after its review began: not known right after a push, whose
  // head the Hub may not have read yet.
  const isOfOlderCommit = ({ pipeline, headOid, settling }) =>
    Boolean(!settling && pipeline.headOid && headOid && pipeline.headOid !== headOid);

  function sectionHead({ pipeline }, { findings, error }, isOld) {
    const agents = [...new Set((pipeline.stages ?? []).map(({ agent }) => agent).filter(Boolean))];
    const says = [
      countText(pipeline.findingsCount, "finding"),
      agents.join(", "),
      isPipelineActive(pipeline) ? "still at work" : "",
      findings || error ? "" : "reading…",
    ];
    const head = el("header", "brief-section-head");
    head.append(
      uiIcon("shieldCheck"),
      el("strong", "", "What the review found"),
      el("span", "brief-quiet", says.filter(Boolean).join(" · ")),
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

  // One finding: where it is, what is wrong, what the judge said of it, and the fix proposed. Of
  // a repository that may not be the open one: a path its words name is no button.
  function findingBox(item, finding) {
    const { id, text, fix, verdict } = finding;
    const box = el("article", "brief-thread");
    const head = el("div", "brief-comment-head");
    head.append(el("strong", "", id), placeOf(item, finding));
    if (verdict?.word) head.append(el("span", "brief-quiet", verdict.word));

    const body = el("div", "brief-comment");
    body.append(head, markdownView(text, "md-small", { files: false }));
    if (fix?.trim())
      body.append(labeledMarkdown("Suggested fix", fix, "md-small", { files: false }));
    if (verdict?.text)
      body.append(labeledMarkdown("Judge", verdict.text, "md-small", { files: false }));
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
