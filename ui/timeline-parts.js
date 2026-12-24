// What the stages of a timeline say of a run: for how long, what it does, what it asks.

import { whoRuns } from "./effort.js";
import { foldRun } from "./run-fold.js";
import { isLive, openPermission, openQuestion } from "./run.js";
import { liveRunActivity } from "./status.js";

// Formats an elapsed duration in seconds into a compact human string ("42s", "3m 12s", "1h 04m").
export function formatElapsed(startedAtSecs, nowMs = Date.now()) {
  if (!Number.isFinite(startedAtSecs) || startedAtSecs <= 0) return "";

  const secs = Math.max(0, Math.floor(nowMs / 1000 - startedAtSecs));
  if (secs < 60) return `${secs}s`;

  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  if (mins < 60) return remSecs > 0 ? `${mins}m ${remSecs}s` : `${mins}m`;

  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;

  return `${hours}h ${String(remMins).padStart(2, "0")}m`;
}

export function truncateText(text, maxChars = 140) {
  const clean = String(text ?? "")
    .replaceAll(/\s+/g, " ")
    .trim();
  if (!clean) return "";
  if (clean.length <= maxChars) return clean;

  return `${clean.slice(0, maxChars - 1).trimEnd()}…`;
}

export function mapReadinessTone(tone) {
  if (tone === "done") return "ok";
  if (tone === "failed") return "bad";
  if (tone === "attention") return "warn";
  if (tone === "accent") return "accent";

  return "neutral";
}

export function runAgentSubline(run, stage, nowMs) {
  const parts = [];
  const agent = run?.agent ?? stage?.agent ?? null;
  const model = run?.model ?? stage?.model ?? null;
  if (agent) parts.push(whoRuns(agent, model, run?.effort ?? stage?.effortRan));
  const live = run && isLive(run);
  if (live && run.startedAt) {
    const elapsed = formatElapsed(run.startedAt, nowMs);
    if (elapsed) parts.push(elapsed);
  }

  const activity = run ? liveRunActivity(run) : null;
  if (activity) parts.push(activity);

  return parts.join(" · ");
}

export function runAttentionReason(run) {
  if (!run) return null;
  if (Array.isArray(run.entries)) {
    const { items } = foldRun(run.entries);
    const perm = openPermission(items);
    if (perm) return `Permission needed: ${truncateText(perm.title || "tool call", 60)}`;

    const q = openQuestion(items);
    if (q) return `Question: ${truncateText(q.message || "waiting for answer", 60)}`;
  } else if (run.waitingFor) {
    // Another repository's run, of which the Hub says only what it waits for.
    const { kind, title } = run.waitingFor;
    return kind === "question"
      ? `Question: ${truncateText(title || "waiting for answer", 60)}`
      : `Permission needed: ${truncateText(title || "tool call", 60)}`;
  } else if (run.status === "waiting" || run.needsAttention) {
    return "Waiting for your response";
  }
  return null;
}
