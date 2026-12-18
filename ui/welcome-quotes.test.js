import assert from "node:assert/strict";
import test from "node:test";

import {
  CURATED_QUOTES,
  dailyFallbackQuote,
  dayLine,
  nextFallbackQuote,
  partOfDay,
} from "./welcome-quotes.js";

test("dailyFallbackQuote is deterministic per calendar day and nextFallbackQuote cycles", () => {
  const a = dailyFallbackQuote(new Date(2026, 11, 11));
  const b = dailyFallbackQuote(new Date(2026, 11, 11));
  assert.deepEqual(a, b);
  assert.ok(a.quote.length > 0 && a.author.length > 0);

  const next = nextFallbackQuote(a.quote);
  assert.notEqual(next.quote, a.quote);
  assert.equal(nextFallbackQuote(CURATED_QUOTES.at(-1).quote).quote, CURATED_QUOTES[0].quote);
});

test("the part of the day turns at five, noon, six and eleven", () => {
  const at = (hour) => partOfDay(new Date(2026, 11, 18, hour));
  assert.deepEqual([0, 4, 5, 11, 12, 17, 18, 22, 23].map(at), [
    "night",
    "night",
    "morning",
    "morning",
    "afternoon",
    "afternoon",
    "evening",
    "evening",
    "night",
  ]);
});

test("the day line greets by the part of the day and names the day", () => {
  assert.equal(dayLine(new Date(2026, 11, 18, 9), "en-GB"), "Good morning · Friday 18 December");
  assert.equal(dayLine(new Date(2026, 11, 18, 19), "en-US"), "Good evening · Friday, December 18");
  assert.equal(dayLine(new Date(2026, 11, 18, 2), "en-GB"), "Late night · Friday 18 December");
});
