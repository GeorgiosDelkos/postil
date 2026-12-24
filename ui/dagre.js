// Loads dagre (ui/vendor/dagre.LICENSE), the layout library of the map and of the flowcharts in
// Markdown, by one script element the first time either is drawn.

const DAGRE_SRC = "vendor/dagre.min.js";
let dagrePromise = null;

export function loadDagre() {
  if (typeof window === "undefined") return Promise.resolve(null);
  if (window.dagre) return Promise.resolve(window.dagre);
  if (dagrePromise) return dagrePromise;

  dagrePromise = new Promise((resolve) => {
    const onLoad = (scriptEl) => () => {
      if (window.dagre) {
        resolve(window.dagre);
      } else {
        scriptEl.remove();
        dagrePromise = null;
        resolve(null);
      }
    };
    const existing = document.querySelector(`script[src="${DAGRE_SRC}"]`);
    if (existing) {
      existing.addEventListener("load", onLoad(existing), { once: true });
      existing.addEventListener(
        "error",
        () => {
          existing.remove();
          dagrePromise = null;
          resolve(null);
        },
        { once: true },
      );

      return;
    }

    const script = document.createElement("script");
    script.src = DAGRE_SRC;
    script.addEventListener("load", onLoad(script), { once: true });
    script.addEventListener("error", () => {
      script.remove();
      dagrePromise = null;
      resolve(null);
    });
    document.head.append(script);
  });

  return dagrePromise;
}
