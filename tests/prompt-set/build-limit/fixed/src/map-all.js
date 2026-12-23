// The results of the async function `work` for each of `items`, in their order, with at most
// `limit` calls at the same time. The first failure rejects, and no call starts after it.
export async function mapAll(items, work, limit = 1) {
  const results = new Array(items.length);
  let next = 0;
  let failed = false;

  const worker = async () => {
    while (!failed && next < items.length) {
      const at = next;
      next += 1;
      try {
        results[at] = await work(items[at]);
      } catch (error) {
        failed = true;
        throw error;
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));

  return results;
}
