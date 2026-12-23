// Days are "2026-01-31" strings, in UTC. A month too short for the day gives its last one.
export function addMonths(day, months) {
  const [year, month, date] = day.split("-").map(Number);
  const last = new Date(Date.UTC(year, month + months, 0)).getUTCDate();
  const moved = new Date(Date.UTC(year, month - 1 + months, Math.min(date, last)));

  return moved.toISOString().slice(0, 10);
}
