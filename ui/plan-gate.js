// Shared Lane pipeline store for the workspace.
//
// Fetches `GET api/pipelines` and notifies the dedicated Runs and Reviews views (and their
// sidebar badges) when pipelines change.

export function planGateView() {
  let pipelines = [];

  // The text of the last list read, so a read that brings the same list tells no one: a run's
  // every change asks again, many times a second while an agent streams.
  let lastText = null;

  // The read under way, and whether another was asked for meanwhile: at most one request is in
  // flight, and the asks during it make one more read after it, not one each.
  let reading = null;
  let again = false;
  const changeListeners = new Set();

  function notifyChange(removed = []) {
    for (const listener of changeListeners) listener(pipelines, { removed });
  }

  async function read() {
    let next;
    try {
      const response = await fetch("api/pipelines");
      const text = await response.text();
      // A failed read says nothing about the pipelines: the last list stays, and the next
      // sync reads them again.
      if (!response.ok || text === lastText) return;

      const list = JSON.parse(text);
      next = Array.isArray(list) ? list : [];
      lastText = text;
    } catch {
      // As a failed read.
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
    onChange(listener) {
      changeListeners.add(listener);
      return () => changeListeners.delete(listener);
    },
  };
}
