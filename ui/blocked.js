// What holds an issue back (#296), as the Hub found it as its last full fetch landed
// (src/hub/blocked.rs, `blockedBy`): its `blocked` label, the open issues its body says it is
// blocked by or depends on, and those GitHub's issue dependencies name. Up next says so,
// linked to the blocking issue, and does not recommend starting it; "Start anyway" still does.
// Kept free of DOM globals so `node --test` tests it directly.

// `{ text, url, title }` for an issue `hubItem` something blocks, else null. `text` names the
// first blocking issue ("Blocked by api#4"), or the label when only that blocks it; `url` is
// that issue's page; `title` names every blocker. An issue Postil cannot read counts as open
// and is said to be unknown.
export function blockerOf(hubItem) {
  const blockers = hubItem?.kind === "issue" ? (hubItem.blockedBy ?? []) : [];
  if (blockers.length === 0) return null;

  const issues = blockers.filter((each) => each.source !== "label");
  const named = blockers.map(blockerWords);
  const title = `Blocked by ${named.join(", ")}`;
  const [first] = issues;
  if (!first) return { text: "Blocked", url: null, title };

  const more = issues.length > 1 ? ` +${issues.length - 1}` : "";
  const unknown = first.unknown && first.url ? " (unknown)" : "";

  return { text: `Blocked by ${first.reference}${unknown}${more}`, url: first.url ?? null, title };
}

function blockerWords(blocker) {
  if (blocker.source === "label") return `the label “${blocker.reference}”`;
  // Issues no query read (a new issue's dependencies, those past the first 20 a body names)
  // have no page, and hold it all the same.
  if (blocker.unknown && !blocker.url) return `${blocker.reference} (so it is held)`;
  if (blocker.unknown) return `${blocker.reference} (Postil cannot read it, so it counts as open)`;

  return blocker.source === "dependency"
    ? `${blocker.reference} (a GitHub dependency)`
    : blocker.reference;
}
