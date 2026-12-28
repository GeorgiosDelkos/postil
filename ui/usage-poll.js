// Following the usage (`api/usage`) while the server still reads it: looking for agents, or
// asking the providers for their quotas.

const POLL_MS = 1000;
// Longer than a check of the server's lasts at most (`LOADING_TIMEOUT`, src/usage/quota.rs).
const MAX_POLLS = 180;

// Whether the server is still reading what `view` says.
export function isReading(view) {
  return Boolean(view?.scanning || view?.polling);
}

// Runs `read()` again a second after each view that is still being read, MAX_POLLS times at most.
// No new wait starts while the window is hidden; when it shows again, it reads at once if
// `isWanted()` and `lastView()` is still being read.
export function usagePoll({ read, isWanted, lastView }) {
  let timer = null;
  let polls = 0;

  function stop() {
    clearTimeout(timer);
    timer = null;
  }

  document.addEventListener("visibilitychange", () => {
    if (document.hidden || timer !== null || polls >= MAX_POLLS) return;
    if (isWanted() && isReading(lastView())) read();
  });

  return {
    // Takes the view just read; it is asked for again only when `isOn`.
    follow(view, isOn) {
      stop();
      if (!isReading(view)) {
        polls = 0;
      } else if (isOn && polls < MAX_POLLS && !document.hidden) {
        polls += 1;
        timer = setTimeout(() => {
          timer = null;
          read();
        }, POLL_MS);
      }
    },
    stop,
    // Stops, and counts from none again.
    restart() {
      stop();
      polls = 0;
    },
    isWaiting: () => timer !== null,
  };
}
