// Loads dagre (ui/vendor/dagre.LICENSE), the layout library of the map and of the flowcharts in
// Markdown, by one script element the first time either is drawn.

const DAGRE_SRC = "vendor/dagre.min.js";
let dagrePromise = null;

// The library, or null when it did not load; the next call then tries again.
export function loadDagre() {
  if (typeof window === "undefined") return Promise.resolve(null);
  if (window.dagre) return Promise.resolve(window.dagre);
  if (dagrePromise) return dagrePromise;

  dagrePromise = new Promise((resolve) => {
    const script = document.createElement("script");
    const settle = () => {
      if (!window.dagre) {
        script.remove();
        dagrePromise = null;
      }

      resolve(window.dagre ?? null);
    };
    script.src = DAGRE_SRC;
    script.addEventListener("load", settle);
    script.addEventListener("error", settle);
    document.head.append(script);
  });

  return dagrePromise;
}
