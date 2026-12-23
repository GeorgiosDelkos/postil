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

// Whether `version` is in `range`: "1.2.3" for that version alone, ">=1.2.3" for it and
// newer, "^1.2.3" for it and newer with the same left-most part that is not zero.
export function satisfies(version, range) {
  const wanted = parse(version);
  if (range.startsWith(">=")) return compare(wanted, parse(range.slice(2))) >= 0;

  if (range.startsWith("^")) {
    const lowest = parse(range.slice(1));
    const first = lowest.findIndex((part) => part !== 0);
    const fixed = lowest.slice(0, first === -1 ? 3 : first + 1);

    return compare(wanted, lowest) >= 0 && fixed.every((part, at) => part === wanted[at]);
  }

  return compare(wanted, parse(range)) === 0;
}
