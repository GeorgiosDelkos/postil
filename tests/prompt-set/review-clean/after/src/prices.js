// The price that applies on `day`: the last of `prices` whose `from` is not after it, or null.
// `prices` is sorted by `from`, oldest first, each `from` once. Days are "2026-01-31" strings.
export function priceOn(prices, day) {
  // Every price before `low` applies by `day`; none from `high` on does.
  let low = 0;
  let high = prices.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if (prices[middle].from <= day) low = middle + 1;
    else high = middle;
  }

  return low === 0 ? null : prices[low - 1];
}
