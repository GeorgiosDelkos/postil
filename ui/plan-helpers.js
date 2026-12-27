// Pure helpers for plans: their Markdown, the editor's lists, and what there is to publish.

export const PLAN_QUICK_ACTIONS = [
  {
    id: "draft",
    label: "Draft Plan",
    prompt:
      "Inspect the repository and draft a concrete implementation plan covering architecture, exact file steps, invariants, risks, and tests.",
    split: false,
  },
  {
    id: "clarify",
    label: "Clarify Scope",
    prompt:
      "Inspect the relevant code and ask the sharpest clarifying questions or flag key tradeoffs before we lock in the plan.",
    split: false,
  },
  {
    id: "split",
    label: "Split Sub-Issues",
    prompt:
      "Break this plan into clean, independently shippable PR-sized sub-issues with clear scope, file steps, and dependencies.",
    split: true,
  },
  {
    id: "tests",
    label: "Tighten Tests",
    prompt:
      "Review our test strategy and edge cases against the existing test suite in this repository and strengthen the verification plan.",
    split: false,
  },
];

export function planStatusLabel(status) {
  switch (status) {
    case "running":
      return "Planning…";
    case "ready":
      return "Ready";
    case "published":
      return "Published";
    default:
      return "Drafting";
  }
}

export function hasActivePlanRun(plans) {
  return (plans ?? []).some((p) => Boolean(p.activeRunId) || p.status === "running");
}

// What `plan` holds, to tell what a turn changed. Its keys are sorted: the server gives them in one
// order when the plans are read and in another when it answers a stop or a save.
export function turnState(plan) {
  const isMap = (value) => value && typeof value === "object" && !Array.isArray(value);
  const sorted = (_, value) =>
    isMap(value)
      ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
      : value;
  const text = (value) => JSON.stringify(value, sorted);

  return {
    document: text(plan.document ?? null),
    subIssues: text(plan.subIssues ?? []),
    judge: text(plan.judge ?? null),
  };
}

// True only when the plan has a substantive PlanDocument (summary + approach or steps) and no
// active planning run is in progress. Matches Rust's `PlanSession::is_ready_to_publish`.
export function isPlanReadyToPublish(plan) {
  if (!plan || plan.activeRunId || plan.status === "running") return false;

  const doc = plan.document;
  if (!doc) return false;

  const hasSummary = Boolean(String(doc.summary ?? "").trim());
  const hasDetail = Boolean(String(doc.approach ?? "").trim()) || (doc.steps?.length ?? 0) > 0;

  return hasSummary && hasDetail;
}

export function selectedUnpublishedSubIssues(plan) {
  return (plan?.subIssues ?? []).filter((s) => s.included !== false && !s.issueNumber);
}

// The issue `plan` was published as: the one that holds it whole, or its sub-issues' parent, as
// the server has it (src/site/plan_routes.rs, `published_parent`).
export function publishedParent(plan) {
  const holds = (issue) => issue.role === "parent" || issue.role === "issue";

  return (plan?.publishedIssues ?? []).find(holds) ?? null;
}

// The sub-issues still to make of a plan whose issue is on GitHub, such as those of a split that
// stopped halfway. None for a plan not published yet.
export function splitRemainder(plan) {
  return publishedParent(plan) ? selectedUnpublishedSubIssues(plan) : [];
}

// The sub-issues of a plan that are not among the issues it was published as.
export function subIssuesNotPublished(plan) {
  const made = new Set((plan?.publishedIssues ?? []).map((issue) => issue.number));

  return (plan?.subIssues ?? []).filter((sub) => !made.has(sub.issueNumber));
}

// What the server made of a plan on GitHub, `issues` of `api/plans/publish`, in words.
export function publishedWords(issues) {
  const subs = issues.filter((issue) => issue.role === "sub-issue");
  const main = issues.find((issue) => issue.role !== "sub-issue");
  const numbers = subs.map((issue) => `#${issue.number}`).join(", ");
  if (!main) return `Published ${numbers}.`;

  return subs.length > 0
    ? `Published #${main.number}, with ${numbers} under it.`
    : `Published #${main.number}.`;
}

// Formats a PlanDocument as GitHub-flavored Markdown with alerts for the center Preview pane.
export function planDocumentToMarkdown(plan) {
  const doc = plan?.document;
  if (!doc) return "";

  const parts = [];
  if (doc.summary) {
    parts.push(`## Summary\n\n${doc.summary}`);
  }

  if (doc.approach) {
    parts.push(`## Approach\n\n${doc.approach}`);
  }

  if (doc.steps?.length) {
    const lines = doc.steps.map((s) =>
      s.path ? `- [ ] \`${s.path}\` — ${s.change}` : `- [ ] ${s.change}`,
    );
    parts.push(`## Implementation Steps\n\n${lines.join("\n")}`);
  }

  if (doc.invariants?.length) {
    const lines = doc.invariants.map((item) => `> - ${String(item).replace(/\r?\n/g, "\n>   ")}`);
    parts.push(`> [!IMPORTANT]\n> **Invariants & Constraints**\n${lines.join("\n")}`);
  }

  if (doc.risks?.length) {
    const lines = doc.risks.map((item) => `> - ${String(item).replace(/\r?\n/g, "\n>   ")}`);
    parts.push(`> [!WARNING]\n> **Risks & Edge Cases**\n${lines.join("\n")}`);
  }

  if (doc.tests?.length) {
    const lines = doc.tests.map((item) => `- [ ] ${item}`);
    parts.push(`## Verification & Tests\n\n${lines.join("\n")}`);
  }

  return parts.join("\n\n");
}

// Parses newline-separated lines from the Plan editor form into trimmed non-empty strings.
export function parseLinesList(text) {
  return String(text ?? "")
    .split(/\r?\n/)
    .map((line) => line.replace(/^\s*[-*]\s*/, "").trim())
    .filter(Boolean);
}

// Parses "path :: change" or plain step lines from the Plan editor form into PlanStep items.
export function parseStepsList(text) {
  return String(text ?? "")
    .split(/\r?\n/)
    .map((line) => line.replace(/^\s*[-*]\s*(\[[ xX]\]\s*)?/, "").trim())
    .filter(Boolean)
    .map((line) => {
      const sep = line.indexOf(" — ");
      if (sep > 0) {
        const rawPath = line.slice(0, sep).replace(/^`|`$/g, "").trim();
        const change = line.slice(sep + 3).trim();
        if (rawPath && change) return { path: rawPath, change };
      }

      const colon = line.indexOf(": ");
      if (colon > 0 && /[./]/.test(line.slice(0, colon))) {
        const rawPath = line.slice(0, colon).replace(/^`|`$/g, "").trim();
        const change = line.slice(colon + 2).trim();
        if (rawPath && change) return { path: rawPath, change };
      }

      return { path: null, change: line };
    });
}

export function formatStepsForEditor(steps) {
  return (steps ?? []).map((s) => (s.path ? `${s.path} — ${s.change}` : s.change)).join("\n");
}

export function primaryPublishedIssue(plan) {
  if (!plan) return null;
  if (plan.sourceIssue) return plan.sourceIssue;

  return publishedParent(plan) ?? plan.publishedIssues?.[0] ?? null;
}

// What starting `plan` starts. `issue` is the one to build, null when there is none on GitHub yet
// or none can start, which `why` says then. A plan with sub-issues starts them one at a time, each
// a pull request of its own: `sub` is the first that is open, not started, and after no other that
// is still open. `standingOf(number)` is where an issue stands (hub-model.js, `issueStanding`).
export function planStart(plan, standingOf) {
  const subs = (plan.subIssues ?? []).filter((sub) => sub.included !== false);
  if (subs.length === 0) return { issue: primaryPublishedIssue(plan), sub: null, why: null };

  const made = subs.filter((sub) => sub.issueNumber);
  if (made.length === 0) return { issue: null, sub: null, why: null };

  const isOver = (sub) => Boolean(sub.issueNumber) && standingOf(sub.issueNumber) === "closed";
  const waitsFor = (sub) =>
    subs.find((other) => other !== sub && sub.dependsOn?.includes(other.id) && !isOver(other));
  const open = made.filter((sub) => standingOf(sub.issueNumber) === "open");
  const next = open.find((sub) => !waitsFor(sub));
  if (next) {
    const issue = { number: next.issueNumber, title: next.title, url: next.issueUrl ?? "" };

    return { issue, sub: next, why: null };
  }

  const no = (why) => ({ issue: null, sub: null, why });
  if (open.length > 0) {
    const first = waitsFor(open[0]);

    return no(
      first.issueNumber ? `#${first.issueNumber} is to be done first` : "Publish the rest first",
    );
  }
  if (made.some((sub) => standingOf(sub.issueNumber) === "unknown")) {
    return no("Its issues are not read from GitHub yet");
  }

  return no(
    made.length < subs.length ? "Publish the rest first" : "Its issues are all started or done",
  );
}

// The part of `plan` that its sub-issue `sub` is: its own steps, under the whole plan's
// invariants. Null for one without steps, which is still to be planned.
export function subIssueDocument(plan, sub) {
  if (!sub.steps?.length) return null;

  return {
    summary: sub.summary || sub.title,
    approach: `This is one part of a larger plan, "${plan.title}". Do only this part.`,
    steps: sub.steps,
    invariants: plan.document?.invariants ?? [],
    risks: [],
    tests: [],
  };
}

// A plan's name where it stands beside issues and their priorities: its id is `P<n>`
// (src/plans.rs), the shape of a priority tier, so "P2" alone over issue #2 reads as its
// priority (#297).
export function planTag(id) {
  return id ? `Plan ${id}` : "Plan";
}

// What the editor of `plan` starts from: each field as the text of its box.
export function editorDraft(plan) {
  const doc = plan.document ?? {};
  const lines = (list) => (list ?? []).join("\n");

  return {
    title: plan.title,
    goal: plan.goal ?? "",
    labels: (plan.labels ?? []).join(", "),
    summary: doc.summary ?? "",
    approach: doc.approach ?? "",
    steps: formatStepsForEditor(doc.steps),
    invariants: lines(doc.invariants),
    risks: lines(doc.risks),
    tests: lines(doc.tests),
  };
}

// The PlanDocument the editor's `draft` holds, null when nothing of one is written. One with no
// summary goes by `title`.
export function draftDocument(draft, title) {
  const doc = {
    summary: draft.summary.trim(),
    approach: draft.approach.trim(),
    steps: parseStepsList(draft.steps),
    invariants: parseLinesList(draft.invariants),
    risks: parseLinesList(draft.risks),
    tests: parseLinesList(draft.tests),
  };
  if (Object.values(doc).every((part) => part.length === 0)) return null;

  return { ...doc, summary: doc.summary || title };
}
