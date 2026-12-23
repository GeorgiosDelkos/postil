import { addMonths } from "./dates.js";

// The days the first `count` invoices of a subscription that started on `start` are due.
export function invoiceDays(start, count) {
  const days = [];
  let day = start;
  while (days.length < count) {
    days.push(day);
    day = addMonths(day, 1);
  }

  return days;
}
