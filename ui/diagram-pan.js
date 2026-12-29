// The map's pan and zoom: by the wheel, a pinch, a drag, the buttons over the diagram, and the
// glide to a node.

import { centreOn, clampTransform, fitTransform, resizedTransform, zoomAt } from "./diagram.js";
import { READABLE } from "./diagram-near.js";
import { el, plainButton } from "./dom.js";

// A click's pan to a node, in ms: as the side panes move (docs/design.md, "Motion").
const GLIDE_MS = 160;

// How much one notch of a pinch zooms: e^(-deltaY / 100). Arbitrary, read by feel on a
// trackpad.
const PINCH_RATE = 0.01;

// `view` is the map's state (diagram-view.js), of which this keeps `transforms`, reads `drawn`,
// and clears `pendingCentre` once that node is centred; `body` holds the drawn diagram.
// `onDrag()` follows a drag that moved, and `onResize()` a new size of `body`, before the diagram
// is moved to it.
export function diagramPan({ view, body, onDrag, onResize }) {
  // The frame a glide asked for, and the one a pan or zoom is drawn in, or null.
  let glide = null;
  let scheduled = null;

  // The drag under way: where it started, where the pointer is (`atX`, `atY`), and the transform
  // it started from. Or null.
  let panning = null;

  // Where the last glide goes.
  let glideTarget = null;

  // The size of `body` each drawing's transform was last placed in, by its key.
  const placedIn = new Map();

  // The size of `body` as last measured, by the ResizeObserver or `placeDrawn`.
  let cachedViewport = { width: 0, height: 0 };
  function viewport() {
    if (cachedViewport.width > 0 && cachedViewport.height > 0) return cachedViewport;
    return { width: body.clientWidth, height: body.clientHeight };
  }

  function transform() {
    return view.transforms.get(view.drawn.key) ?? { x: 0, y: 0, scale: 1 };
  }

  // Keeps `next` as the drawn diagram's pan and zoom, drawn with the next frame.
  function setTransform(next) {
    view.transforms.set(view.drawn.key, next);
    scheduled ??= requestAnimationFrame(() => {
      scheduled = null;
      if (view.drawn) drawTransform(transform());
    });
  }

  // Draws the diagram at `next`, brought back if that would lose every node. In a pane hidden
  // meanwhile, which has no size, no node is in view and `next` is kept as it is.
  function drawTransform(next) {
    const { key, positioned } = view.drawn;
    const size = viewport();
    const kept = size.width > 0 ? clampTransform(positioned, size, next) : next;
    view.transforms.set(key, kept);
    applyTransform();
  }

  function applyTransform() {
    const { drawn } = view;
    const { x, y, scale } = transform();
    drawn.pane.setAttribute("transform", `translate(${x} ${y}) scale(${scale})`);
    const percent = Math.round(scale * 100);
    if (percent === drawn.zoomPercent) return;

    drawn.zoomPercent = percent;
    drawn.zoomReadout.textContent = `${percent}%`;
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

    glideTarget = target;
    const from = transform();
    const started = performance.now();
    const frame = (now) => {
      const t = Math.min(1, (now - started) / GLIDE_MS);
      const eased = 1 - (1 - t) ** 3;
      const at = (a, b) => a + (b - a) * eased;
      drawTransform({
        x: at(from.x, target.x),
        y: at(from.y, target.y),
        scale: at(from.scale, target.scale),
      });
      glide = t < 1 ? requestAnimationFrame(frame) : null;
    };
    glide = requestAnimationFrame(frame);
  }

  // Glides to show the whole diagram.
  function glideToFit() {
    if (!view.drawn) return;

    followSize();
    glideTo(fitTransform(view.drawn.positioned, viewport()));
  }

  // Glides to put the centre of `box` in the middle.
  function glideToBox(box) {
    followSize();
    glideTo(centreOn(box, viewport(), transform()));
  }

  // Fits a diagram drawn for the first time, once the pane has a size. The part near a file
  // (diagram-near.js) that is too long for that is shown at a size to read, from the file's own
  // nodes on.
  function fitOnce() {
    const { key, positioned, part } = view.drawn;
    if (view.transforms.has(key) || viewport().width === 0) return;

    const whole = fitTransform(positioned, viewport());
    const own = part && whole.scale < READABLE && middleOf(part.own, positioned);
    const placed = own ? centreOn(own, viewport(), { ...whole, scale: READABLE }) : whole;
    view.transforms.set(key, placed);
  }

  // The box around the nodes `ids`.
  function middleOf(ids, { byId }) {
    const boxes = [...ids].map((id) => byId.get(id));
    const x = Math.min(...boxes.map((box) => box.x));
    const y = Math.min(...boxes.map((box) => box.y));

    return {
      x,
      y,
      width: Math.max(...boxes.map((box) => box.x + box.width)) - x,
      height: Math.max(...boxes.map((box) => box.y + box.height)) - y,
    };
  }

  // Moves the drawn diagram's transform to the size of the pane now, when it was placed in
  // another. A glide still under way ends where it was going. Called before anything aims at a
  // place in the pane too: a map shown again has its new size before the ResizeObserver says so,
  // which would then move what was aimed for that size already.
  function followSize() {
    const { key, positioned } = view.drawn;
    const from = placedIn.get(key);
    const to = viewport();
    if (to.width === 0) return;

    placedIn.set(key, to);
    if (!from || !view.transforms.has(key)) return;

    if (from.width === to.width && from.height === to.height) return;

    const placed = glide ? glideTarget : transform();
    stopGlide();
    const moved = resizedTransform(positioned, from, to, placed);
    view.transforms.set(key, moved);

    // A drag under way goes on from there.
    if (panning) panning = { ...panning, x: panning.atX, y: panning.atY, from: moved };
  }

  // Set from gesturestart to gestureend (below): the pinch's ctrl+wheel events then zoom
  // nothing.
  let gesturing = false;

  body.addEventListener(
    "wheel",
    (event) => {
      // The card over the map scrolls what of it does not fit.
      if (!view.drawn || event.target.closest(".map-peek")) return;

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
  body.addEventListener("pointerdown", (event) => {
    if (
      !view.drawn ||
      event.button !== 0 ||
      event.target.closest("[data-node-id], .map-zoom, .map-peek")
    )
      return;

    stopGlide();
    body.setPointerCapture(event.pointerId);
    const { clientX: x, clientY: y } = event;
    panning = { x, y, atX: x, atY: y, from: transform(), id: view.drawn.key };
    body.classList.add("panning");
  });
  body.addEventListener("pointermove", (event) => {
    // A redraw while the button is down (a run ended) may have put a card, or another
    // diagram, in its place: the drag pans only the diagram it started on.
    if (!panning || view.drawn?.key !== panning.id) return;
    if (event.clientX !== panning.x || event.clientY !== panning.y) onDrag();
    const { from } = panning;
    panning.atX = event.clientX;
    panning.atY = event.clientY;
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

  // A pane resized (a divider, the window, the code beside it) keeps what was in the middle
  // there, or the whole diagram in view, brought back if it lost every node; a diagram drawn
  // while the pane had no size is fitted once it has one, or centred on the node `revealNode`
  // asked for.
  new ResizeObserver((entries) => {
    const rect = entries[0]?.contentRect;
    if (rect) cachedViewport = { width: rect.width, height: rect.height };
    if (!view.drawn || viewport().width === 0) return;

    onResize();
    followSize();
    fitOnce();
    drawTransform(transform());
    centrePending();
  }).observe(body);

  // Pans to `box` when none of it is in view.
  function glideIfOff(box) {
    followSize();
    const { x, y, scale } = transform();
    const { width, height } = viewport();
    const left = x + box.x * scale;
    const top = y + box.y * scale;
    const off =
      left + box.width * scale < 0 || left > width || top + box.height * scale < 0 || top > height;
    if (off) glideToBox(box);
  }

  // Pans just so far that all of `box` is in view, left of what covers `covered` px at the right.
  function glideInto(box, covered) {
    followSize();
    const EDGE = 16;
    const now = transform();
    const { width, height } = viewport();
    const into = (at, size, room) => {
      if (size + EDGE * 2 > room) return (room - size) / 2;

      return Math.min(Math.max(at, EDGE), room - EDGE - size);
    };
    const left = now.x + box.x * now.scale;
    const top = now.y + box.y * now.scale;
    const dx = into(left, box.width * now.scale, width - covered) - left;
    const dy = into(top, box.height * now.scale, height) - top;
    if (dx !== 0 || dy !== 0) glideTo({ ...now, x: now.x + dx, y: now.y + dy });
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
    const button = (text, title, label, act) => {
      const made = plainButton("map-zoom-btn", text);
      made.title = title;
      made.setAttribute("aria-label", label);
      made.addEventListener("click", act);
      bar.append(made);

      return made;
    };
    button("−", "Zoom out", "Zoom out", () => zoomBy(1 / 1.25));
    const readout = button("100%", "Fit diagram (0)", "Fit diagram", glideToFit);
    readout.classList.add("map-zoom-fit");
    button("+", "Zoom in", "Zoom in", () => zoomBy(1.25));

    return { bar, readout };
  }

  // Centres the node `revealNode` asked for, once its diagram is drawn in a pane with a size.
  function centrePending() {
    const box = view.pendingCentre && view.drawn?.positioned.byId.get(view.pendingCentre);
    if (!box || viewport().width === 0) return;

    view.pendingCentre = null;
    followSize();
    if (view.drawn.part) glideInto(box, 0);
    else setTransform(centreOn(box, viewport(), transform()));
    view.drawn.cards.get(box.id)?.focus({ preventScroll: true });
  }

  // Places the diagram just drawn. What was drawn around it may have changed the height of
  // `body` before the ResizeObserver says so: it is measured here, so the first fit does not
  // jump a frame later.
  function placeDrawn() {
    const { clientWidth: width, clientHeight: height } = body;
    if (width > 0 && height > 0) {
      cachedViewport = { width, height };
      followSize();
    }

    fitOnce();
    applyTransform();
  }

  // Stops the glide and the pan still to be drawn: they are the diagram's that is drawn no more.
  function stopMoving() {
    stopGlide();
    if (scheduled !== null) cancelAnimationFrame(scheduled);
    scheduled = null;
  }

  return {
    hasSize: () => viewport().width > 0,
    isPanning: () => Boolean(panning),
    placeDrawn,
    stopGlide,
    stopMoving,
    glideToFit,
    glideToBox,
    glideIfOff,
    glideInto,
    centrePending,
    zoomControls,
  };
}
