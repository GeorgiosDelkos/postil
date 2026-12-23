import { parseDuration } from "./duration.js";

// Calls `poll` every `config.pollEvery`, and returns a function that stops it.
export function startPolling(config, poll, timers = globalThis) {
  const timer = timers.setInterval(poll, parseDuration(config.pollEvery) * 1000);

  return () => timers.clearInterval(timer);
}
