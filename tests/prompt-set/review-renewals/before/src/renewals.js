import { addMonths } from "./calendar.js";

// Charges `subscription` for every period that began by `today` and was not charged yet, and
// returns it with `periods`, how many were charged so far. The first begins on `start`.
export function renew(subscription, today, ledger) {
  let { periods } = subscription;
  for (;;) {
    const day = addMonths(subscription.start, periods);
    if (day > today) return { ...subscription, periods };

    ledger.charge(subscription.customer, subscription.cents, day);
    periods += 1;
  }
}

// Renews every subscription that has not ended by `today`.
export function renewAll(subscriptions, today, ledger) {
  return subscriptions.map((subscription) =>
    subscription.end && subscription.end <= today
      ? subscription
      : renew(subscription, today, ledger),
  );
}
