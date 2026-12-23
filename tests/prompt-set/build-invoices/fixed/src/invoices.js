import { addMonths } from "./dates.js";

// The days the first `count` invoices of a subscription that started on `start` are due. Each
// is counted from the start, so a short month does not move the ones after it.
export function invoiceDays(start, count) {
  return Array.from({ length: count }, (_, months) => addMonths(start, months));
}
