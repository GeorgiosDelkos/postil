import assert from "node:assert/strict";
import test from "node:test";

import { CURATED_QUOTES, dailyFallbackQuote, nextFallbackQuote } from "./welcome-quotes.js";

test("dailyFallbackQuote is deterministic per calendar day and nextFallbackQuote cycles", () => {
  const a = dailyFallbackQuote(new Date(2026, 11, 11));
  const b = dailyFallbackQuote(new Date(2026, 11, 11));
  assert.deepEqual(a, b);
  assert.ok(a.quote.length > 0 && a.author.length > 0);

  const next = nextFallbackQuote(a.quote);
  assert.notEqual(next.quote, a.quote);
  assert.equal(nextFallbackQuote(CURATED_QUOTES.at(-1).quote).quote, CURATED_QUOTES[0].quote);
});
