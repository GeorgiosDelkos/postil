// Shared Lane pipeline store for the workspace.
//
// Fetches `GET api/pipelines` and notifies the dedicated Runs and Reviews views (and their
// sidebar badges) when pipelines change, and when they begin or cease to be readable.

// How long after a failed read the pipelines are read again: doubled each failure, to the most.
const RETRY_MS = 1000;
const RETRY_MAX_MS = 15_000;

export function planGateView() {
  let pipelines = [];

  // The text of the last list read, so a read that brings the same list tells no one: a run's
  // every change asks again, many times a second while an agent streams.
  let lastText = null;

  // The read under way, and whether another was asked for meanwhile: at most one request is in
  // flight, and the asks during it make one more read after it, not one each.
  let reading = null;
  let again = false;
  // Why the last read failed, or null: the list is then the one read before it. Read again by
  // itself, as the change behind the failed read may have been the last to tell of.
  let failure = null;
  let retryIn = RETRY_MS;
  let retryTimer = null;
  const changeListeners = new Set();

  function notifyChange(removed = []) {
    for (const listener of changeListeners) listener(pipelines, { removed });
  }

  function readFailed(why) {
    const told = failure === why;
    failure = why;
    clearTimeout(retryTimer);
    retryTimer = setTimeout(sync, retryIn);
    retryIn = Math.min(retryIn * 2, RETRY_MAX_MS);
    if (!told) notifyChange();
  }

  async function read() {
    let next;
    try {
      const response = await fetch("api/pipelines");
      const text = await response.text();
      // A failed read says nothing about the pipelines: the last list stays, said to be old.
      if (!response.ok) throw new Error(text);

      next = pipelines;
      if (text !== lastText) {
        const list = JSON.parse(text);
        next = Array.isArray(list) ? list : [];
      }
      const recovered = failure !== null;
      failure = null;
      retryIn = RETRY_MS;
      clearTimeout(retryTimer);
      if (text === lastText && !recovered) return;

      lastText = text;
    } catch (error) {
      readFailed(String(error?.message ?? error));

      return;
    }

    const nextIds = new Set(next.map((p) => p.id));
    const removed = pipelines.filter((p) => !nextIds.has(p.id)).map((p) => p.id);
    pipelines = next;
    notifyChange(removed);
  }

  // Reads the pipelines; resolves once the list read is as new as this call.
  function sync() {
    if (reading) {
      again = true;
      return reading;
    }
    reading = (async () => {
      do {
        again = false;
        await read();
      } while (again);
      reading = null;
    })();
    return reading;
  }

  return {
    sync,
    pipelines: () => pipelines,
    // Why the pipelines could not be read again, while they could not; else null.
    failure: () => failure,
    onChange(listener) {
      changeListeners.add(listener);
      return () => changeListeners.delete(listener);
    },
  };
}
