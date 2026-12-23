const MILLISECONDS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 };

// The milliseconds in a duration such as "250ms", "30s", "5m" or "2h".
export function parseDuration(text) {
  const match = /^(\d+)(ms|s|m|h)$/.exec(text);
  if (match === null) throw new Error(`not a duration: ${text}`);

  return Number(match[1]) * MILLISECONDS[match[2]];
}
