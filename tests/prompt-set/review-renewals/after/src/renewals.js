import { addDays, addMonths } from "./calendar.js";

// The day the period after the one that begins on `day` begins.
function following(day, every) {
  return every === "week" ? addDays(day, 7) : addMonths(day, 1);
}

// Charges `subscription` for every period that began by `today` and was not charged yet, and
// returns it with `next`, the day the first period not charged begins. A new one has no `next`:
// its first period begins on `start`.
export function renew(subscription, today, ledger) {
  let next = subscription.next ?? subscription.start;
  while (next <= today) {
    ledger.charge(subscription.customer, subscription.cents, next);
    next = following(next, subscription.every);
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
