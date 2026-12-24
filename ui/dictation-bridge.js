// The page's side of the native speech recognition (src/dictation.rs): what the page asks of it
// goes out as a message, and what it says comes in through `emit`, to every listener.
export function dictationBridge() {
  const listeners = new Set();

  return {
    start(options) {
      const payload = options ? JSON.stringify(options) : "";
      window.ipc?.postMessage(payload ? `dictation:start:${payload}` : "dictation:start");
    },
    stop() {
      window.ipc?.postMessage("dictation:stop");
    },
    cancel() {
      window.ipc?.postMessage("dictation:cancel");
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    emit(event) {
      // A copy: one that starts to listen meanwhile hears of the next event, not of this one.
      for (const listener of Array.from(listeners)) {
        try {
          listener(event);
        } catch (error) {
          console.error(error);
        }
      }
    },
  };
}
