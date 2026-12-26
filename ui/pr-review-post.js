// Posting a review of a pull request to GitHub, and starting the fix of what it asks for.

import { errorText } from "./dom.js";
import {
  autoPrVerdict,
  draftsLeftOut,
  formatPrReviewFixInstructions,
  pruneStale,
} from "./reviews-overview.js";

// What the page says of a posted review: `outcome` is the server's answer (src/github.rs,
// `PrReviewOutcome`), or null, `sent` how many comments it was sent, and `kept` how many of them
// stay drafts.
function postedText(pr, outcome, { verdict, sent, kept }) {
  const inline = `${outcome?.inlinePosted ?? sent} inline`;
  const folded = outcome?.foldedIntoBody ?? 0;
  const where = folded > 0 ? `${inline}, ${folded} folded into body` : `${inline} comments`;
  const parts = [`Submitted review to PR #${pr.number} (${where}).`];
  if (outcome?.effectiveVerdict === "comment" && verdict !== "comment") {
    parts.push("Posted as comment on your own PR.");
  }

  const leftOut = outcome?.leftOut?.length ?? 0;
  if (leftOut > 0) {
    const drafts = kept > 0 ? `; ${kept} kept as drafts` : "";
    parts.push(`${leftOut} did not fit in its body${drafts}.`);
  }

  return parts.join(" ");
}

// The body of a review: its summary, then the findings of no line.
function bodyOf(summary, general) {
  if (general.length === 0) return summary;

  const items = general.map(({ id, body }) => `- **${id}**: ${body}`);
  const section = `### Additional Findings\n${items.join("\n")}`;

  return summary ? `${summary}\n\n${section}` : section;
}

// `drafts` is what the page holds of the reviews (pr-review-drafts.js, `reviewDrafts`).
export function reviewPoster({ drafts, onPrSubmitted, onPostAndFixPr, onRedraw }) {
  // All by the id of the review's pipeline. What is under way: `{ pr, what }`, "post" or "fix".
  const doing = new Map();
  const errors = new Map();

  // Posted but not recorded by the server: posting again would post it twice, so Post stays off
  // for them until the page reloads.
  const unrecorded = new Set();

  // Just posted from here: once the page reads the review back as posted, Post moves to the
  // drawer, and the focus it had goes to what then leads.
  const justPosted = new Set();

  // Posted, with a fix that could not be started: what it is to fix, so that trying again posts
  // nothing twice.
  const pendingFixes = new Map();

  // Does `work` for review `pr`, which stands as `doing` it; what it throws is its error.
  async function during(pr, what, work) {
    doing.set(pr.id, { pr, what });
    errors.delete(pr.id);
    onRedraw();
    try {
      await work();
    } catch (error) {
      errors.set(pr.id, errorText(error));
    } finally {
      doing.delete(pr.id);
      onRedraw();
    }
  }

  // Posts review `pr`; what it posted.
  async function send(pr) {
    await drafts.readComments(pr.number);
    // Only now read, they take what the engineer wrote of a finding rejected since: it was not
    // on the page as Post was pressed, which might even have approved.
    if (drafts.keepEditsOfGone(pr)) {
      throw new Error(
        "Not posted: the judge rejected a finding you edited, and your text of it is now in the review. Read it, and post again.",
      );
    }

    const snapshot = drafts.snapshotOf(pr);
    const { findings, manualComments: sent, summary } = snapshot;
    const onLine = ({ path, line }) => path && line;
    const inline = findings.filter(onLine);
    const comments = [
      ...inline.map(({ path, line, body }) => ({ path, line, body })),
      ...sent.map(({ path, line, side, body, commit }) => ({
        path,
        line,
        side: side || "RIGHT",
        body,
        commit: commit || undefined,
      })),
    ];
    const verdict = autoPrVerdict(pr.status, findings.length + sent.length);
    const response = await fetch("api/pr/submit-review", {
      method: "POST",
      body: JSON.stringify({
        pipeline: pr.id,
        number: pr.number,
        verdict,
        body: bodyOf(
          summary,
          findings.filter((finding) => !onLine(finding)),
        ),
        comments,
        lastSubmittedAt: pr.prReviewSubmitted?.submittedAt ?? null,
      }),
    });
    if (!response.ok) throw new Error((await response.text()) || `HTTP ${response.status}`);

    const outcome = await response.json().catch(() => null);
    const kept = draftsLeftOut(sent, inline.length, outcome?.leftOut);
    drafts.clearPosted(
      pr,
      sent.filter((comment) => !kept.includes(comment)),
      findings,
    );
    if (outcome?.notRecorded) {
      unrecorded.add(pr.id);
      throw new Error(outcome.notRecorded);
    }

    onPrSubmitted(postedText(pr, outcome, { verdict, sent: comments.length, kept: kept.length }));

    return snapshot;
  }

  // Starts the fix of what `snapshot` holds. `refs` are the branches of the pull request,
  // `{ headRef, baseRef }`, and `failure` what is said when it cannot start.
  async function launchFix(pr, snapshot, refs, failure) {
    if (snapshot.findings.length + snapshot.manualComments.length === 0) return;

    const fixInstructions = formatPrReviewFixInstructions(pr, snapshot);
    try {
      await onPostAndFixPr({ pr, fixInstructions, ...refs });
    } catch (error) {
      throw new Error(`${failure}: ${errorText(error)}`, { cause: error });
    }
  }

  // Posts review `pr`, and with `fixRefs`, the branches of its pull request, starts the fix.
  async function post(pr, fixRefs = null) {
    if (doing.has(pr.id) || unrecorded.has(pr.id)) return;

    await during(pr, "post", async () => {
      const snapshot = await send(pr);
      justPosted.add(pr.id);
      if (!fixRefs) return;

      const failure = `Review posted to PR #${pr.number}, but could not start fix`;
      try {
        await launchFix(pr, snapshot, fixRefs, failure);
        pendingFixes.delete(pr.id);
      } catch (error) {
        pendingFixes.set(pr.id, { snapshot, refs: fixRefs });
        throw error;
      }
    });
  }

  // Starts the fix of what is kept of review `pr`, which was posted before.
  async function fix(pr, refs) {
    if (doing.has(pr.id)) return;

    const failure = `Could not start fix for PR #${pr.number}`;
    await during(pr, "fix", () => launchFix(pr, drafts.snapshotOf(pr), refs, failure));
  }

  // Starts the fix that could not be started after review `pr` was posted.
  async function retryFix(pr) {
    if (doing.has(pr.id)) return;

    const { snapshot, refs } = pendingFixes.get(pr.id);
    const failure = `Review already posted to PR #${pr.number}, but could not start fix`;
    await during(pr, "fix", async () => {
      await launchFix(pr, snapshot, refs, failure);
      pendingFixes.delete(pr.id);
    });
  }

  return {
    post,
    fix,
    retryFix,
    // How review `pr` stands: what it is `doing`, its `error`, and whether it is `unrecorded` or
    // waits for a `pendingFix`.
    standingOf: ({ id }) => ({
      doing: doing.get(id)?.what ?? null,
      error: errors.get(id) ?? null,
      unrecorded: unrecorded.has(id),
      pendingFix: pendingFixes.has(id),
    }),
    clearError: ({ id }) => errors.delete(id),
    // Whether review `pr` was just posted, told once.
    takeJustPosted: ({ id }) => justPosted.delete(id),
    // The reviews that are being posted or fixed.
    underWay: () => [...doing.values()].map(({ pr }) => pr),
    // Lets go of how posting the reviews `ids`, which run again, went: what they find is new.
    forgetPosts(ids) {
      for (const id of ids) {
        errors.delete(id);
        unrecorded.delete(id);
        justPosted.delete(id);
        pendingFixes.delete(id);
      }
    },
    forgetGone(prPipelines) {
      const ids = new Set(prPipelines.map((pr) => pr.id));
      pruneStale(errors, ids);
      pruneStale(pendingFixes, ids);
    },
  };
}
