// Pure helpers for Hub Planning Mode: filtering, repo grouping, Markdown preview formatting,
// and sub-issue handoff summaries.

export const PLAN_STATUS_TABS = [
  ["all", "All"],
  ["drafting", "Drafting"],
  ["ready", "Ready"],
  ["published", "Published"],
];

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

export function planStatusTone(status) {
  switch (status) {
    case "running":
      return "tone-live";
    case "ready":
      return "tone-accent";
    case "published":
      return "tone-added";
    default:
      return "tone-muted";
  }
}

export function hasActivePlanRun(plans) {
  return (plans ?? []).some((p) => Boolean(p.activeRunId) || p.status === "running");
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

export function countPlansByStatus(plans) {
  const counts = { all: 0, drafting: 0, ready: 0, published: 0 };
  for (const plan of plans ?? []) {
    counts.all += 1;
    if (plan.status === "published") counts.published += 1;
    else if (plan.status === "ready") counts.ready += 1;
    else counts.drafting += 1;
  }
  return counts;
}

export function filterPlans(plans, { status = "all", query = "" } = {}) {
  const needle = String(query ?? "")
    .trim()
    .toLowerCase();
  return (plans ?? []).filter((plan) => {
    if (status === "drafting" && plan.status !== "drafting" && plan.status !== "running") {
      return false;
    }
    if (status === "ready" && plan.status !== "ready") return false;
    if (status === "published" && plan.status !== "published") return false;
    if (!needle) return true;
    const hay = [
      plan.id,
      plan.title,
      plan.repoName,
      plan.goal,
      plan.sourceIssue ? `#${plan.sourceIssue.number}` : "",
      ...(plan.labels ?? []),
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(needle);
  });
}

export function groupPlansByRepo(plans) {
  const map = new Map();
  for (const plan of plans ?? []) {
    const key = plan.repoPath || plan.repoName || "Repository";
    let group = map.get(key);
    if (!group) {
      group = {
        repoPath: plan.repoPath,
        repoName: plan.repoName || "Repository",
        plans: [],
      };
      map.set(key, group);
    }
    group.plans.push(plan);
  }
  return [...map.values()].sort((a, b) => a.repoName.localeCompare(b.repoName));
}

export function selectedUnpublishedSubIssues(plan) {
  return (plan?.subIssues ?? []).filter((s) => s.included !== false && !s.issueNumber);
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
  const list = plan.publishedIssues ?? [];
  return list.find((i) => i.role === "parent" || i.role === "issue") ?? list[0] ?? null;
}
