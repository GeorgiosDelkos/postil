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
// the place of the option picked before, whatever they wrote around it, or goes under their words.
export function answerWith(decision, option, draft = "") {
  const picked = (each) => `Go with: ${each}`;
  const kept = draft.trim();
  // The longest first: an option can begin with the words of another.
  const before = decisionChoices(decision)
    .map((each) => picked(each.option))
    .toSorted((a, b) => b.length - a.length)
    .find((each) => `\n${kept}`.includes(`\n${each}`));
  if (!before) return kept ? `${kept}\n${picked(option)}` : picked(option);

  const at = `\n${kept}`.indexOf(`\n${before}`);

  return kept.slice(0, at) + picked(option) + kept.slice(at + before.length);
}
