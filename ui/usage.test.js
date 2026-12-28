import assert from "node:assert/strict";
import test from "node:test";

import {
  compactQuotaWindows,
  formatCost,
  formatCredits,
  formatDuration,
  formatPercent,
  formatReset,
  formatRetry,
  formatTokens,
  hasQuotaData,
  hiddenQuotaWarning,
  lastReadText,
  mergeUsageView,
  needsAction,
  nextQuotaRetry,
  quotaRetryWait,
  quotaTone,
  quotaUnknown,
  summaryItems,
  tightestQuotaText,
  tightestQuotaWindow,
  tokenBreakdownTitle,
  usageUrl,
  visibleQuotaAgents,
} from "./usage.js";

test("formatTokens compacts counts cleanly", () => {
  assert.equal(formatTokens(0), "0");
  assert.equal(formatTokens(842), "842");
  assert.equal(formatTokens(12_450), "12.5k");
  assert.equal(formatTokens(145_000), "145k");
  assert.equal(formatTokens(1_420_000), "1.42M");
});

test("formatDuration formats seconds, minutes, and hours", () => {
  assert.equal(formatDuration(0), "0s");
  assert.equal(formatDuration(45), "45s");
  assert.equal(formatDuration(252), "4m 12s");
  assert.equal(formatDuration(3900), "1h 05m");
});

test("formatCost formats USD, small non-zero amounts, and other currencies", () => {
  assert.equal(formatCost(null, null), "—");
  assert.equal(formatCost(1.42, "USD"), "$1.42");
  assert.equal(formatCost(0.002, "USD"), "<$0.01");
  assert.equal(formatCost(3.5, "EUR"), "3.50 EUR");
});

test("formatPercent and quotaTone clamp values and pick thresholds", () => {
  assert.equal(formatPercent(62.4), "62%");
  assert.equal(formatPercent(4.5), "4.5%");
  assert.equal(formatPercent(120), "100%");
  assert.equal(quotaTone(79.9), "normal");
  assert.equal(quotaTone(80), "warn");
  assert.equal(quotaTone(95), "critical");
});

test("formatReset renders countdowns in minutes, hours, and days", () => {
  const now = 1_700_000_000;
  assert.equal(formatReset(null, now), "");
  assert.equal(formatReset(now + 30, now), "resets soon");
  assert.equal(formatReset(now + 42 * 60, now), "resets in 42m");
  assert.equal(formatReset(now + 2 * 3600 + 14 * 60, now), "resets in 2h 14m");
  assert.equal(formatReset(now + 3 * 86_400 + 4 * 3600, now), "resets in 3d 4h");
});

test("formatCredits handles unlimited, spent/limit, and remaining balances", () => {
  assert.equal(formatCredits({ unlimited: true }), "Unlimited");
  assert.equal(formatCredits({ used: 4.2, limit: 50, currency: "USD" }), "$4.20 / $50.00");
  assert.equal(formatCredits({ remaining: 12.5 }), "12.5 left");
});

test("summaryItems, usageUrl, and tokenBreakdownTitle format view metadata", () => {
  const items = summaryItems({
    runs: 1,
    totalTokens: 160,
    cost: { amount: 0.02, currency: "USD" },
    durationSecs: 12,
  });
  assert.deepEqual(items, [
    { label: "run", value: "1" },
    { label: "tokens", value: "160" },
    { label: "reported", value: "$0.02" },
    { label: "active", value: "12s" },
  ]);
  assert.equal(usageUrl("api/usage", "project", "7d"), "api/usage?scope=project&range=7d");
  assert.ok(tokenBreakdownTitle({ inputTokens: 120, outputTokens: 30 }).includes("Input:"));
});

test("compactQuotaWindows, tightestQuotaWindow, tightestQuotaText, and visibleQuotaAgents", () => {
  const quota = {
    status: "ok",
    windows: [
      { label: "Gemini models (5h)", shortLabel: "5h", usedPercent: 35.3 },
      { label: "Gemini models (weekly)", shortLabel: "wk", usedPercent: 81.2 },
      { label: "Claude & GPT (5h)", usedPercent: 0 },
    ],
  };
  const compact = compactQuotaWindows(quota);
  assert.equal(compact.length, 2);
  assert.equal(tightestQuotaText(quota), "wk 81%", "one window: the tightest");
  assert.equal(tightestQuotaWindow(quota).label, "wk");
  assert.equal(tightestQuotaWindow(quota).tone, "warn");

  const creditsOnly = {
    status: "ok",
    windows: [],
    credits: { used: 12.5, limit: 50, currency: "USD" },
  };
  assert.equal(tightestQuotaText(creditsOnly), "$12.50 / $50.00");
  assert.equal(tightestQuotaText({ status: "unavailable", windows: [] }), "");

  const agents = [
    { name: "Claude", builtIn: true, found: "/bin/claude" },
    { name: "Antigravity", builtIn: true, found: "/bin/agy" },
    { name: "Custom", builtIn: false, found: "/bin/custom" },
  ];
  assert.deepEqual(
    visibleQuotaAgents(agents, ["Antigravity"]).map((a) => a.name),
    ["Antigravity"],
  );
  assert.deepEqual(
    visibleQuotaAgents(agents, []).map((a) => a.name),
    ["Claude", "Antigravity"],
  );
});

test("a limit the ring leaves out warns once it is nearly used up", () => {
  const quota = (used) => ({
    status: "ok",
    windows: [
      { label: "Gemini models (5h)", shortLabel: "5h", usedPercent: 96 },
      { label: "Claude & GPT (5h)", usedPercent: used },
    ],
  });

  assert.equal(hiddenQuotaWarning(quota(89)), null);
  assert.deepEqual(hiddenQuotaWarning(quota(97)), {
    text: "Claude & GPT (5h) 97%",
    tone: "critical",
  });
  assert.equal(hiddenQuotaWarning({ ...quota(97), status: "unavailable" }), null);
});

test("cached quota data stays displayable during loading and transient errors", () => {
  const cachedWindows = [{ label: "5-hour session", shortLabel: "5h", usedPercent: 92 }];
  const loadingCached = { status: "loading", windows: cachedWindows };
  const errorCached = { status: "error", message: "HTTP 429", windows: cachedWindows };
  const unavailable = { status: "unavailable", message: "Signed out", windows: cachedWindows };

  assert.equal(hasQuotaData(loadingCached), true);
  assert.equal(hasQuotaData(errorCached), true);
  assert.equal(hasQuotaData(unavailable), false);
  assert.equal(hasQuotaData({ status: "loading", windows: [] }), false);

  assert.equal(tightestQuotaText(loadingCached), "5h 92%");
  assert.equal(tightestQuotaText(errorCached), "5h 92%");
  assert.equal(tightestQuotaText(unavailable), "");
});

test("mergeUsageView preserves agents across rescans, refreshes, and transient errors", () => {
  const previous = {
    scanning: false,
    polling: false,
    agents: [
      {
        name: "Claude",
        builtIn: true,
        found: "/bin/claude",
        quota: {
          status: "ok",
          plan: "Max",
          windows: [{ label: "5-hour session", shortLabel: "5h", usedPercent: 42 }],
          fetchedAt: 1000,
        },
      },
      {
        name: "Codex",
        builtIn: true,
        found: "/bin/codex",
        quota: {
          status: "ok",
          plan: "Plus",
          windows: [{ label: "5-hour window", shortLabel: "5h", usedPercent: 15 }],
          fetchedAt: 1000,
        },
      },
    ],
  };

  // While scanning (agents === null), previous agents stay visible.
  const scanning = mergeUsageView(previous, { scanning: true, polling: true, agents: null });
  assert.equal(scanning.scanning, true);
  assert.equal(scanning.agents.length, 2);

  // Loading or error with empty windows keeps previous quota data; unavailable clears it.
  const refreshing = mergeUsageView(previous, {
    scanning: false,
    polling: true,
    agents: [
      {
        name: "Claude",
        builtIn: true,
        found: "/bin/claude",
        quota: { status: "loading", windows: [] },
      },
      {
        name: "Codex",
        builtIn: true,
        found: "/bin/codex",
        quota: { status: "error", message: "timeout", windows: [] },
      },
    ],
  });
  assert.equal(refreshing.agents[0].quota.status, "loading");
  assert.equal(refreshing.agents[0].quota.plan, "Max");
  assert.equal(refreshing.agents[0].quota.windows[0].usedPercent, 42);
  assert.equal(refreshing.agents[1].quota.status, "error");
  assert.equal(refreshing.agents[1].quota.message, "timeout");
  assert.equal(refreshing.agents[1].quota.windows[0].usedPercent, 15);

  // Explicit unavailable (e.g. signed out) does not retain stale quota windows.
  const signedOut = mergeUsageView(previous, {
    scanning: false,
    polling: false,
    agents: [
      {
        name: "Claude",
        builtIn: true,
        found: "/bin/claude",
        quota: { status: "unavailable", message: "Session expired", windows: [] },
      },
      {
        name: "Codex",
        builtIn: true,
        found: "/bin/codex",
        quota: {
          status: "ok",
          plan: "Plus",
          windows: [{ label: "5-hour window", shortLabel: "5h", usedPercent: 20 }],
          fetchedAt: 2000,
        },
      },
    ],
  });
  assert.equal(signedOut.agents[0].quota.status, "unavailable");
  assert.deepEqual(signedOut.agents[0].quota.windows, []);
  assert.equal(signedOut.agents[1].quota.windows[0].usedPercent, 20);
});

test("an agent whose quota check failed keeps its place in the top bar, and says when it is checked again (#346)", () => {
  const failed = {
    name: "Claude",
    quota: { status: "error", windows: [], message: "rate-limited (HTTP 429)", retryAt: 1_000 },
  };
  assert.equal(quotaUnknown(failed), true);
  const checking = { name: "Claude", quota: { status: "loading", windows: [] } };
  assert.equal(quotaUnknown(checking), false, "not put in the bar while first checked");
  assert.equal(quotaUnknown(checking, new Set(["Claude"])), true, "kept there while checked again");
  const signedOut = { name: "Claude", quota: { status: "unavailable", windows: [] } };
  assert.equal(quotaUnknown(signedOut, new Set(["Claude"])), false);
  const read = {
    name: "Claude",
    quota: { status: "error", windows: [{ label: "5h", shortLabel: "5h", usedPercent: 40 }] },
  };
  assert.equal(quotaUnknown(read), false, "the last reading shows instead");

  assert.equal(nextQuotaRetry([failed, { name: "Grok", quota: { status: "ok" } }]), 1_000);
  assert.equal(
    nextQuotaRetry([failed, { name: "Codex", quota: { status: "error", retryAt: 400 } }]),
    400,
  );
  assert.equal(nextQuotaRetry([read]), null);
  assert.equal(nextQuotaRetry(undefined), null);

  assert.equal(formatRetry(1_000, 990), "checked again within a minute");
  assert.equal(formatRetry(1_000, 1_000 - 14 * 60 - 10), "checked again in 15m");
  assert.equal(formatRetry(undefined, 0), "");

  // A failure with no data of its own keeps the last reading, and when it is checked again.
  const merged = mergeUsageView(
    { agents: [{ name: "Claude", quota: read.quota }] },
    { agents: [{ name: "Claude", quota: { ...failed.quota } }] },
  );
  assert.equal(merged.agents[0].quota.retryAt, 1_000);
  assert.equal(merged.agents[0].quota.windows.length, 1);
});

test("numbers kept past a failed check say when they were read", () => {
  const read = new Date(2026, 11, 27, 8, 5);
  const quota = { status: "error", fetchedAt: read.getTime() / 1000 };
  assert.equal(lastReadText(quota, new Date(2026, 11, 27, 21, 57)), "as of 08:05");
  assert.equal(lastReadText(quota, new Date(2026, 11, 28, 7, 0)), "as of Dec 27, 08:05");
  const checking = { ...quota, status: "loading" };
  assert.equal(lastReadText(checking, new Date(2026, 11, 27, 8, 10)), "");
  assert.equal(lastReadText(checking, new Date(2026, 11, 27, 9, 0)), "as of 08:05");
  assert.equal(lastReadText({ ...quota, status: "ok" }), "");
  assert.equal(lastReadText({ status: "error" }), "");
  assert.equal(lastReadText(undefined), "");
});

test("a check that waits for the engineer is asked again, and keeps its mark over the last reading", () => {
  const signedOut = { status: "unavailable", windows: [], needsAction: true, retryAt: 700 };
  assert.equal(needsAction(signedOut), true);
  assert.equal(needsAction({ status: "unavailable", windows: [] }), false, "an API key, say");
  assert.equal(needsAction(undefined), false);
  const agents = [{ name: "Claude", quota: signedOut }];
  assert.equal(nextQuotaRetry(agents, ["Claude"]), 700);
  assert.equal(nextQuotaRetry(agents, ["Codex"]), null, "not enabled: never asked for by itself");
  assert.equal(quotaRetryWait(agents, ["Claude"], 690_000), 12_000);
  assert.equal(quotaRetryWait(agents, ["Claude"], 800_000), 5000, "due already: not at once");
  assert.equal(quotaRetryWait(agents, [], 0), null);

  const windows = [{ label: "5h", shortLabel: "5h", usedPercent: 40 }];
  const refused = { status: "error", windows: [], message: "sign in", needsAction: true };
  const claude = (quota) => ({ agents: [{ name: "Claude", quota }] });
  const merged = mergeUsageView(claude({ status: "ok", windows }), claude(refused));
  assert.equal(needsAction(merged.agents[0].quota), true);
  const failed = { status: "error", windows: [], message: "offline" };
  assert.equal(needsAction(mergeUsageView(merged, claude(failed)).agents[0].quota), false);
});
