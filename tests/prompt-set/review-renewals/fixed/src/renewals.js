import { addDays, addMonths } from "./calendar.js";

// The day the period after the one that begins on `day` begins. Counted from `start`: a month
// without its day of the month moves that one period alone.
function following(day, { every, start }) {
  if (every === "week") return addDays(day, 7);

  const months = (text) => Number(text.slice(0, 4)) * 12 + Number(text.slice(5, 7));

  return addMonths(start, months(day) - months(start) + 1);
}

// Charges `subscription` for every period that began by `today` and was not charged yet, and
// returns it with `next`, the day the first period not charged begins. A new one has no `next`:
// its first period begins on `start`.
export function renew(subscription, today, ledger) {
  let next = subscription.next ?? subscription.start;
  while (next <= today) {
    ledger.charge(subscription.customer, subscription.cents, next);
    next = following(next, subscription);
  }

  return { ...subscription, next };
}

// Renews every subscription that has not ended by `today`.
export function renewAll(subscriptions, today, ledger) {
  return subscriptions.map((subscription) =>
    subscription.end && subscription.end <= today
      ? subscription
      : renew(subscription, today, ledger),
  );
}
