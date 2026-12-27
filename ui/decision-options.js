// The options of an implementer's decision (src/lane.rs, `DecisionOption`), as the decision
// card lists them: `{ option, tradeoffs }`, tradeoffs null when it gave none. A decision saved
// before options had tradeoffs holds plain strings, which read as options with none.
export function decisionChoices(decision) {
  const choices = [];
  for (const entry of decision?.options ?? []) {
    const option = typeof entry === "string" ? entry : entry?.option;
    if (typeof option !== "string" || !option.trim()) continue;

    const tradeoffs = typeof entry === "string" ? null : entry.tradeoffs;
    choices.push({
      option: option.trim(),
      tradeoffs: typeof tradeoffs === "string" && tradeoffs.trim() ? tradeoffs.trim() : null,
    });
  }
  return choices;
}

// The engineer's answer once they pick `option` of `decision`, with `draft` in the box: it takes
// the place of another option picked before, and goes under words of their own.
export function answerWith(decision, option, draft = "") {
  const picked = (each) => `Go with: ${each}`;
  const kept = draft.trim();
  const isPick = decisionChoices(decision).some((each) => picked(each.option) === kept);

  return kept && !isPick ? `${kept}\n${picked(option)}` : picked(option);
}
