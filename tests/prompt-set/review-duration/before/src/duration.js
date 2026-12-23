const SECONDS = { s: 1, m: 60, h: 3600 };

// The seconds in a duration such as "30s", "5m" or "2h".
export function parseDuration(text) {
  const match = /^(\d+)(s|m|h)$/.exec(text);
  if (match === null) throw new Error(`not a duration: ${text}`);

  return Number(match[1]) * SECONDS[match[2]];
}
