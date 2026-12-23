// Days are "2026-01-31" strings, without a time zone.
const DAY_MS = 24 * 60 * 60 * 1000;

const text = (time) => new Date(time).toISOString().slice(0, 10);

export function addDays(day, count) {
  return text(Date.parse(day) + count * DAY_MS);
}

// `day` moved `count` months on; the last day of the month when that one has no such day.
export function addMonths(day, count) {
  const [year, month, date] = day.split("-").map(Number);
  const last = new Date(Date.UTC(year, month - 1 + count + 1, 0)).getUTCDate();

  return text(Date.UTC(year, month - 1 + count, Math.min(date, last)));
}
