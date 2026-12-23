const tails = new Map();

// Runs `work` once every earlier work of the same `key` is over, and gives what it gives.
export async function locked(key, work) {
  const before = tails.get(key) ?? Promise.resolve();
  const mine = before.then(work, work);
  tails.set(key, mine);

  try {
    return await mine;
  } finally {
    if (tails.get(key) === mine) tails.delete(key);
  }
}
