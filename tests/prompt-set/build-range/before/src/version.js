const VERSION = /^(\d+)\.(\d+)\.(\d+)$/;

function parse(text) {
  const match = VERSION.exec(text);
  if (match === null) throw new Error(`not a version: ${text}`);

  return match.slice(1).map(Number);
}

// Below 0 when `a` is older than `b`, 0 when they are the same, above 0 when it is newer.
function compare(a, b) {
  for (let part = 0; part < 3; part += 1) {
    if (a[part] !== b[part]) return a[part] - b[part];
  }

  return 0;
}

// Whether `version` is in `range`: "1.2.3" for that version alone, ">=1.2.3" for it and newer.
export function satisfies(version, range) {
  const wanted = parse(version);
  if (range.startsWith(">=")) return compare(wanted, parse(range.slice(2))) >= 0;

  return compare(wanted, parse(range)) === 0;
}
