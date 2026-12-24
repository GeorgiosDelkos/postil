// The map's pan and zoom: by the wheel, a pinch, a drag, the buttons over the diagram, and the
// glide to a node.

import { centreOn, clampTransform, fitTransform, zoomAt } from "./diagram.js";
import { el, plainButton } from "./dom.js";

// A click's pan to a node, in ms: as the side panes move (docs/design.md, "Motion").
const GLIDE_MS = 160;

// How much one notch of a pinch zooms: e^(-deltaY / 100). Arbitrary, read by feel on a
// trackpad.
const PINCH_RATE = 0.01;

// `view` is the map's state (diagram-view.js), of which it reads `drawn` and `pendingCentre` and
// keeps `transforms`; `body` holds the drawn diagram. `onDrag()` follows a drag that moved.
export function diagramPan({ view, body, onDrag }) {
  let glide = null;

  let cachedViewport = { width: 0, height: 0 };
  function viewport() {
    if (cachedViewport.width > 0 && cachedViewport.height > 0) return cachedViewport;
    return { width: body.clientWidth, height: body.clientHeight };
  }

  function transform() {
    return view.transforms.get(view.drawn.diagram.id) ?? { x: 0, y: 0, scale: 1 };
  }

  let transformRaf = null;
  function scheduleApplyTransform() {
    if (transformRaf !== null) return;
    transformRaf = requestAnimationFrame(() => {
      transformRaf = null;
      if (!view.drawn) return;

      view.transforms.set(
        view.drawn.diagram.id,
        clampTransform(view.drawn.positioned, viewport(), transform()),
      );
      applyTransform();
    });
  }

  function setTransform(next, { immediate = false } = {}) {
    if (immediate) {
      view.transforms.set(
        view.drawn.diagram.id,
        clampTransform(view.drawn.positioned, viewport(), next),
      );
      applyTransform();
    } else {
      view.transforms.set(view.drawn.diagram.id, next);
      scheduleApplyTransform();
    }
  }

  function applyTransform() {
    if (!view.drawn) return;

    const { x, y, scale } = transform();
    view.drawn.pane.setAttribute("transform", `translate(${x} ${y}) scale(${scale})`);
    if (view.drawn.zoomReadout) {
      const pct = Math.round(scale * 100);
      if (pct !== view.drawn.lastZoomPct) {
        view.drawn.lastZoomPct = pct;
        view.drawn.zoomReadout.textContent = `${pct}%`;
      }
    }
  }

  function stopGlide() {
    if (glide) cancelAnimationFrame(glide);
    glide = null;
  }

  // Pans to `target` over GLIDE_MS, easing out, or at once when motion is reduced. Any pan or
  // zoom by hand stops it; once it lands no frame is asked for.
  function glideTo(target) {
    stopGlide();
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return setTransform(target);

    const from = transform();
    const started = performance.now();
    const frame = (now) => {
      const t = Math.min(1, (now - started) / GLIDE_MS);
      const eased = 1 - (1 - t) ** 3;
      const at = (a, b) => a + (b - a) * eased;
      setTransform(
        {
          x: at(from.x, target.x),
          y: at(from.y, target.y),
          scale: at(from.scale, target.scale),
        },
        { immediate: true },
      );
      glide = t < 1 ? requestAnimationFrame(frame) : null;
    };
    glide = requestAnimationFrame(frame);
  }

  // Set from gesturestart to gestureend (below): the pinch's ctrl+wheel events then zoom
  // nothing.
  let gesturing = false;

  body.addEventListener(
    "wheel",
    (event) => {
      if (!view.drawn) return;

      event.preventDefault();
      stopGlide();
      const now = transform();
      if (event.ctrlKey) {
        // The gesture events below zoom a pinch already: a second zoom here would double it.
        if (gesturing) return;

        // A trackpad pinch arrives as a wheel with the control key (WebKit).
        const bounds = body.getBoundingClientRect();
        const at = { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
        setTransform(zoomAt(now, Math.exp(-event.deltaY * PINCH_RATE), at));
      } else setTransform({ ...now, x: now.x - event.deltaX, y: now.y - event.deltaY });
    },
    { passive: false },
  );

  // WebKit reports a trackpad pinch as gesture events, each with the scale since the gesture
  // began: the zoom follows the change from the last one, about the pointer.
  let pinched = 1;
  let gestureBounds = null;
  body.addEventListener("gesturestart", (event) => {
    event.preventDefault();
    pinched = 1;
    gesturing = true;
    gestureBounds = body.getBoundingClientRect();
  });
  body.addEventListener("gestureend", () => {
    gesturing = false;
    gestureBounds = null;
  });
  body.addEventListener("gesturechange", (event) => {
    if (!view.drawn) return;

    event.preventDefault();
    stopGlide();
    const bounds = gestureBounds ?? body.getBoundingClientRect();
    const at = { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
    setTransform(zoomAt(transform(), event.scale / pinched, at));
    pinched = event.scale;
  });

  // A drag on the background pans; one that starts on a card or zoom control leaves the click to
  // it.
  let panning = null;
  body.addEventListener("pointerdown", (event) => {
    if (!view.drawn || event.button !== 0 || event.target.closest("[data-node-id], .map-zoom"))
      return;

    stopGlide();
    body.setPointerCapture(event.pointerId);
    panning = { x: event.clientX, y: event.clientY, from: transform(), id: view.drawn.diagram.id };
    body.classList.add("panning");
  });
  body.addEventListener("pointermove", (event) => {
    // A redraw while the button is down (a run ended) may have put a card, or another
    // diagram, in its place: the drag pans only the diagram it started on.
    if (!panning || view.drawn?.diagram.id !== panning.id) return;
    if (event.clientX !== panning.x || event.clientY !== panning.y) onDrag();
    const { from } = panning;
    setTransform({
      ...from,
      x: from.x + event.clientX - panning.x,
      y: from.y + event.clientY - panning.y,
    });
  });
  body.addEventListener("lostpointercapture", () => {
    panning = null;
    body.classList.remove("panning");
  });

  // A pane resized (a divider, the window) keeps the pan, brought back if it lost every node;
  // a diagram drawn while the pane had no size is fitted once it has one, or centred on the
  // node `revealNode` asked for.
  new ResizeObserver((entries) => {
    const rect = entries[0]?.contentRect;
    if (rect) cachedViewport = { width: rect.width, height: rect.height };
    if (!view.drawn || viewport().width === 0) return;

    if (!view.transforms.has(view.drawn.diagram.id)) {
      view.transforms.set(view.drawn.diagram.id, fitTransform(view.drawn.positioned, viewport()));
    }

    setTransform(transform(), { immediate: true });
    centrePending();
  }).observe(body);

  // Pans to `box` when none of it is in view.
  function glideIfOff(box) {
    const { x, y, scale } = transform();
    const { width, height } = viewport();
    const left = x + box.x * scale;
    const top = y + box.y * scale;
    const off =
      left + box.width * scale < 0 || left > width || top + box.height * scale < 0 || top > height;
    if (off) glideTo(centreOn(box, viewport(), transform()));
  }

  // Quiet floating zoom/fit controls in the bottom-right corner of the canvas.
  function zoomControls() {
    const bar = el("div", "map-zoom");
    bar.setAttribute("role", "group");
    bar.setAttribute("aria-label", "Zoom");
    const zoomBy = (factor) => {
      if (!view.drawn) return;

      stopGlide();
      const { width, height } = viewport();
      setTransform(zoomAt(transform(), factor, { x: width / 2, y: height / 2 }));
    };
    const out = plainButton("map-zoom-btn", "−");
    out.title = "Zoom out";
    out.setAttribute("aria-label", "Zoom out");
    out.addEventListener("click", () => zoomBy(1 / 1.25));
    const readout = plainButton("map-zoom-btn map-zoom-fit", "100%");
    readout.title = "Fit diagram (0)";
    readout.setAttribute("aria-label", "Fit diagram");
    readout.addEventListener("click", () => {
      if (!view.drawn) return;
      glideTo(fitTransform(view.drawn.positioned, viewport()));
    });
    const zoomIn = plainButton("map-zoom-btn", "+");
    zoomIn.title = "Zoom in";
    zoomIn.setAttribute("aria-label", "Zoom in");
    zoomIn.addEventListener("click", () => zoomBy(1.25));
    bar.append(out, readout, zoomIn);

    return { bar, readout };
  }

  // Centres the node `revealNode` asked for, once its diagram is drawn in a pane with a size.
  function centrePending() {
    const box = view.pendingCentre && view.drawn?.positioned.byId.get(view.pendingCentre);
    if (!box || viewport().width === 0) return;

    view.pendingCentre = null;
    setTransform(centreOn(box, viewport(), transform()));
    view.drawn.cards.get(box.id)?.focus({ preventScroll: true });
  }

  // The viewport measured now, before the ResizeObserver says it.
  function measure() {
    if (body.clientWidth > 0 && body.clientHeight > 0) {
      cachedViewport = { width: body.clientWidth, height: body.clientHeight };
    }
  }

  // Drops a pan still to be drawn.
  function dropScheduled() {
    if (transformRaf !== null) {
      cancelAnimationFrame(transformRaf);
      transformRaf = null;
    }
  }

  return {
    viewport,
    transform,
    applyTransform,
    measure,
    dropScheduled,
    stopGlide,
    glideTo,
    glideIfOff,
    centrePending,
    zoomControls,
    isPanning: () => Boolean(panning),
  };
}
