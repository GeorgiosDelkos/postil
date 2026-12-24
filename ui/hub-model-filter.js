// Which of the Hub's items its filter, its priority and its search leave in sight, and how many
// there are of each kind (hub-model.js).

function itemMatchesQuery(item, needle) {
  if (!needle) return true;
  const parts = [
    item.title,
    item.repoName,
    item.number != null ? `#${item.number}` : "",
    item.hubItem?.priorityReason,
    item.hubItem?.headRef,
    ...(item.hubItem?.labels ?? []),
    item.plan?.id,
    item.plan?.goal,
    item.thread?.branch,
    item.threadId,
    ...(item.openNotes ?? []).map((n) => n.body),
  ];
  return parts.filter(Boolean).join(" ").toLowerCase().includes(needle);
}

function itemMatchesFilter(item, filter, priority) {
  if (priority && priority !== "all") {
    if (item.kind !== "issue" && item.kind !== "pr") return false;
    if (item.hubItem?.priority !== priority) return false;
  }
  switch (filter) {
    case "attention":
      return Boolean(item.timeline?.needsAttention);
    case "active":
      return Boolean(item.timeline?.isActive);
    case "github":
      return item.kind === "issue" || item.kind === "pr";
    case "plans":
      return item.kind === "plan" || Boolean(item.plan);
    case "local":
      return item.kind === "thread" || item.kind === "open-notes";
    default:
      return true;
  }
}

// Whether an item passes `filter`, `priority` and the search `query`, as a function of the item.
export function itemFilter({ filter, priority, query }) {
  const needle = String(query ?? "")
    .trim()
    .toLowerCase();
  return (item) => itemMatchesFilter(item, filter, priority) && itemMatchesQuery(item, needle);
}

// The counts of the filters, whatever filter is on. What needs attention or is at work is counted
// over `topLevel` only: a pull request under its issue shows on the issue's timeline already, and
// would count twice.
export function countItems(all, topLevel) {
  const countOf = (items, filter) =>
    items.filter((item) => itemMatchesFilter(item, filter, "all")).length;

  return {
    all: all.length,
    attention: countOf(topLevel, "attention"),
    active: countOf(topLevel, "active"),
    github: countOf(all, "github"),
    plans: countOf(all, "plans"),
    local: countOf(all, "local"),
  };
}
