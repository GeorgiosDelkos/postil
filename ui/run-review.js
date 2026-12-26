// The review of a run: its stages, what they found, and how it stands. Apart from the document,
// so `node --test` runs it.

import { isLive, statusLine } from "./run.js";
import { runNumber } from "./run-threads.js";
import { countText } from "./dom.js";
import { agentSaid, rulingOf, runFailure } from "./run-reply.js";

// The latest review of run `id` among `views` (every run read so far; src/review.rs): its
// stages, reviewer 1 first, and each finding with the judge's verdict. Null when the run was
// never reviewed. A run reviewed twice shows its second review: a chain starts at reviewer 1.
//
// A verdict is `{ word, text }`: "accepted" or "rejected" with the judge's line about it
// (`rulingOf`, the judge answers "F1: accepted - ..."), "open" with its line of one that is right
// and not fixed, "answered" for a line that says none of these, "judging" while the judge runs,
// "waiting" before it starts, "no word" when it ended without a line, and "not judged" when a
// single reviewer only proposed or the review stopped before its judge (a stage failed or was
// stopped). A finding keeps the team memory it names (`memory`). `notices` are the stages' memory
// notices, each once: why a stage's team memory could not be checked, or why its agent got no
// team memory.
export function reviewOf(id, views) {
  const stages = views
    .filter((view) => view?.review?.of === id)
    .sort((a, b) => runNumber(a) - runNumber(b));
  const start = stages.findLastIndex((view) => view.review.reviewer === 1);
  if (start < 0) return null;

  const chain = stages.slice(start);
  const reviewers = chain[0].review.reviewers;

  // A stage that did not end well, or a proposer whose findings say why it stopped the
  // review, ends the chain before its judge.
  const stopped = chain.some(
    (view) => (!isLive(view) && view.status !== "ended") || stageLog(view.entries).stopped,
  );
  const judge = chain.find((view) => reviewers > 1 && view.review.reviewer === reviewers) ?? null;
  const verdict = (finding) => {
    if (reviewers === 1) return { word: "not judged", text: "" };

    if (!judge) {
      const last = chain.at(-1);

      // Between stages the next reviewer is about to start; a stopped chain has no judge.
      return !stopped && (isLive(last) || chain.length < reviewers)
        ? { word: "waiting", text: "" }
        : { word: "not judged", text: `the review stopped after ${last.id}` };
    }

    const ruling = rulingOf(judge, finding.id);
    if (ruling) return ruling;

    const said = agentSaid(judge, finding.id);
    if (said !== null) {
      // One without a colon, `F1 - accepted`.
      const word = /^(accepted|rejected|open)\b/i.exec(said)?.[1]?.toLowerCase();

      // Of a judge at work, a line without a ruling may be one it is still writing.
      if (word || !isLive(judge)) return { word: word ?? "answered", text: said };
    }

    return { word: isLive(judge) ? "judging" : "no word", text: "" };
  };
  const findings = chain.flatMap((view) =>
    stageLog(view.entries).findings.flatMap((entry) =>
      entry.findings.map((finding) => ({ ...finding, from: view.id, verdict: verdict(finding) })),
    ),
  );
  const problems = chain.flatMap((view) =>
    stageLog(view.entries)
      .findings.filter((entry) => entry.problem)
      .map((entry) => `${view.id}: ${entry.problem}`),
  );
  const notices = [...new Set(chain.map((view) => view.memoryNotice).filter(Boolean))];

  return { stages: chain, reviewers, findings, problems, notices, stopped };
}

// What `reviewOf` reads of a stage's log: its findings entries, and whether the log itself
// ends the chain. Read once per entries list, which is replaced, not changed, when it grows
// (run-fold.js, `foldRun`): every draw of Reviews asks for each reviewed run's review, and a
// stage's log is long.
const stageLogs = new WeakMap();

function stageLog(entries) {
  let log = stageLogs.get(entries);
  if (!log) {
    const findings = entries.filter((entry) => entry.kind === "findings");
    log = {
      findings,
      stopped:
        findings.some((entry) => /stops here/.test(entry.problem ?? "")) ||
        entries.some((entry) => entry.kind === "ended" && entry.reason !== "end_turn"),
    };
    stageLogs.set(entries, log);
  }
  return log;
}

// A short human-readable explanation when a reviewer stage did not finish cleanly, or null.
export function stageReason(stage) {
  if (!stage || isLive(stage)) return null;
  if (stage.status === "failed") return runFailure(stage) ?? "The agent failed before finishing.";
  if (stage.status === "unfinished") return statusLine(stage).text;
  if (stage.status !== "ended") return null;

  const reason = stage.entries?.findLast((entry) => entry.kind === "ended")?.reason;
  if (reason === "end_turn") return null;

  if (reason === "cancelled") {
    const entries = stage.entries ?? [];
    if (entries.some((entry) => entry.kind === "cancelRequested")) return "Stopped by you.";

    const perms = new Map();
    for (const entry of entries) {
      if (entry.kind === "permission") perms.set(entry.request, entry);
    }

    const rejected = entries.findLast((entry) => {
      if (entry.kind !== "answer" || !entry.option) return false;

      const perm = perms.get(entry.request);
      if (!perm) return false;

      const picked = perm.options?.find((opt) => opt.id === entry.option);

      return (
        picked?.kind === "reject_once" ||
        picked?.kind === "reject_always" ||
        /reject/i.test(entry.option)
      );
    });
    if (rejected) {
      const perm = perms.get(rejected.request);
      const what = perm?.title ? `permission for ${perm.title}` : "a tool permission";

      return `Stopped after rejecting ${what}.`;
    }

    return "Stopped before finishing.";
  }

  return statusLine(stage).text;
}

// The findings of `review` that nothing has dealt with. Its judge makes the change of each one it
// accepts and says why of each it rejects (src/review.rs, `judge_prompt`).
export const openFindingsOf = (review) =>
  (review?.findings ?? []).filter(
    ({ verdict }) => !["accepted", "rejected"].includes(verdict?.word),
  );

// How a review stands while one of its reviewers waits for the engineer.
export const WAITS_FOR_YOU = {
  icon: "needs",
  tone: "attention",
  label: "Waiting for your answer…",
  emptyMessage: "A reviewer waits for your answer.",
};

// Overall state of a peer review: distinguishes live, failed, stopped, unreadable, findings,
// and clean runs so a stopped or failed review is never mislabeled as Clean.
export function reviewOutcome(review) {
  const stages = review?.stages ?? [];
  const live = stages.some((stage) => isLive(stage));
  const failed = stages.some((stage) => stage.status === "failed");
  const stopped =
    Boolean(review?.stopped) ||
    stages.some(
      (stage) =>
        (!isLive(stage) && stage.status !== "ended") ||
        stage.entries?.some((entry) => entry.kind === "ended" && entry.reason !== "end_turn"),
    );
  const found = review?.findings?.length ?? 0;
  const open = openFindingsOf(review).length;
  const hasProblems = Boolean(review?.problems?.length);
  if (stages.some((stage) => stage.status === "waiting")) return WAITS_FOR_YOU;

  if (live) {
    return {
      icon: "working",
      tone: "busy",
      label: "Reviewing…",
      emptyMessage: "Review in progress…",
    };
  }

  if (failed) {
    return {
      icon: "failed",
      tone: "failed",
      label: found > 0 ? `${countText(found, "finding")} · Failed` : "Failed",
      emptyMessage: "Review failed before finishing. Click a reviewer to inspect its log.",
    };
  }

  if (stopped) {
    return {
      icon: "stopped",
      tone: "attention",
      label: found > 0 ? `${countText(found, "finding")} · Stopped` : "Stopped",
      emptyMessage: "Review stopped before finishing. Click a reviewer to inspect its log.",
    };
  }

  if (open > 0) {
    const all = countText(found, "finding");

    return {
      icon: "needs",
      tone: "attention",
      label: open < found ? `${open} of ${all} open` : all,
      emptyMessage: "",
    };
  }

  if (hasProblems) {
    return {
      icon: "needs",
      tone: "attention",
      label: "Unreadable",
      emptyMessage: "A reviewer's findings could not be read. Click a reviewer to inspect its log.",
    };
  }

  return {
    icon: "resolved",
    tone: "done",
    label: found > 0 ? `${countText(found, "finding")} dealt with` : "Clean",
    emptyMessage: "No issues raised by reviewers.",
  };
}

// What the run and note dialogs show of a review (`reviewOf`), as plain data to compare:
// each stage's status and each finding with its verdict's word. A stage's entries are left
// out, and so is the judge's line (the verdict's text), which grows with every token while
// the judge writes it: a reviewer that streams leaves the dialogs alone until something shown
// changes. The note dialog, which shows the judge's line, adds it for its own findings.
export function reviewKey(review) {
  if (!review) return null;
  return [
    review.stages.map((stage) => [
      stage.id,
      stage.agent,
      stage.review.reviewer,
      stage.status,
      statusLine(stage),
      stageReason(stage),
    ]),
    review.findings.map(({ id, note, text, fix, path, line, memory, verdict }) => [
      id,
      note,
      text,
      fix,
      path,
      line,
      memory ?? null,
      verdict.word,
    ]),
    review.problems,
    review.notices,
  ];
}
