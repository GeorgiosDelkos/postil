import assert from "node:assert/strict";
import test from "node:test";

import {
  CURATED_QUOTES,
  dailyFallbackQuote,
  formatToday,
  greetingForHour,
  nextFallbackQuote,
} from "./welcome-quotes.js";

test("greetingForHour adapts across morning, afternoon, evening, and late night", () => {
  assert.equal(greetingForHour(8, "Georgios"), "Good morning, Georgios");
  assert.equal(greetingForHour(14, "Georgios"), "Good afternoon, Georgios");
  assert.equal(greetingForHour(19, "Georgios"), "Good evening, Georgios");
  assert.equal(greetingForHour(23, "Georgios"), "Quiet hours, Georgios");
  assert.equal(greetingForHour(3, null), "Quiet hours");
  assert.equal(greetingForHour(10, "  "), "Good morning");
});

test("dailyFallbackQuote is deterministic per calendar day and nextFallbackQuote cycles", () => {
  const a = dailyFallbackQuote(new Date(2026, 11, 11));
  const b = dailyFallbackQuote(new Date(2026, 11, 11));
  assert.deepEqual(a, b);
  assert.ok(a.quote.length > 0 && a.author.length > 0);

  const next = nextFallbackQuote(a.quote);
  assert.notEqual(next.quote, a.quote);
  assert.equal(nextFallbackQuote(CURATED_QUOTES.at(-1).quote).quote, CURATED_QUOTES[0].quote);
  assert.ok(formatToday(new Date(2026, 11, 11)).length > 0);
});
