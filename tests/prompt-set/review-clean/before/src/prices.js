// The price that applies on `day`: the last of `prices` whose `from` is not after it, or null.
// `prices` is sorted by `from`, oldest first, each `from` once. Days are "2026-01-31" strings.
export function priceOn(prices, day) {
  let found = null;
  for (const price of prices) {
    if (price.from <= day) found = price;
  }

  return found;
}
