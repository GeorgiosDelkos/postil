// Shared Lane pipeline store for the workspace.
//
// Fetches `GET api/pipelines` and notifies the dedicated Runs and Reviews views (and their
// sidebar badges) when pipelines change.

export function planGateView() {
  let pipelines = [];
  let activeId = null;
  // The text of the last list read, so a read that brings the same list tells no one: a run's
  // every change asks again, many times a second while an agent streams.
  let lastText = null;
  // The read under way, and whether another was asked for meanwhile: at most one request is in
  // flight, and the asks during it make one more read after it, not one each.
  let reading = null;
  let again = false;
  const changeListeners = new Set();

  function notifyChange() {
    for (const listener of changeListeners) listener(pipelines);
  }

  async function read() {
    try {
      const response = await fetch("api/pipelines");
      const text = await response.text();
      // A failed read says nothing about the pipelines: the last list stays, and the next
      // sync reads them again.
      if (!response.ok || text === lastText) return;
      const list = JSON.parse(text);
      lastText = text;
      pipelines = Array.isArray(list) ? list : [];
      const active = current();
      if (active) activeId = active.id;
      notifyChange();
    } catch {
      // As a failed read.
    }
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

  function current() {
    if (pipelines.length === 0) return null;
    return pipelines.find((p) => p.id === activeId) ?? pipelines[0];
  }

  return {
    sync,
    current,
    pipelines: () => pipelines,
    onChange(listener) {
      changeListeners.add(listener);
      return () => changeListeners.delete(listener);
    },
    select(id) {
      activeId = id;
      notifyChange();
    },
  };
}
