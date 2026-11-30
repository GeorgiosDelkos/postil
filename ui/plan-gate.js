// Shared Lane pipeline store for the workspace.
//
// Fetches `GET api/pipelines`, notifies the dedicated Runs and Reviews views (and their
// sidebar badges) when pipelines change, and keeps the legacy inline strip/gate placeholders
// inside the code pane hidden so pipeline runs never overlay files or the map.

export function planGateView({ stripEl, gateEl }) {
  let pipelines = [];
  let activeId = null;
  let syncSeq = 0;
  const changeListeners = new Set();

  function notifyChange() {
    for (const listener of changeListeners) listener(pipelines);
  }

  async function fetchJson(route, init) {
    const response = await fetch(route, init);
    const text = await response.text();
    if (!response.ok) throw new Error(text);
    return JSON.parse(text);
  }

  async function sync() {
    const seq = ++syncSeq;
    try {
      const list = await fetchJson("api/pipelines");
      if (seq !== syncSeq) return;
      pipelines = Array.isArray(list) ? list : [];
      const active = current();
      if (active) activeId = active.id;
      render();
    } catch {
      if (seq !== syncSeq) return;
      pipelines = [];
      render();
    }
  }

  function current() {
    if (pipelines.length === 0) return null;
    return pipelines.find((p) => p.id === activeId) ?? pipelines[0];
  }

  function render() {
    notifyChange();
    if (stripEl) stripEl.hidden = true;
    if (gateEl) gateEl.hidden = true;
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
      render();
    },
  };
}
