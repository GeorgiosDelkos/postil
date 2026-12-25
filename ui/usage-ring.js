// The ring of what is left of an agent's quota, in the top bar and in the Usage sheet.

const SVG = "http://www.w3.org/2000/svg";

const RING_TONE = { warn: "you", critical: "fail" };

// The tone class's name (`tone-<it>`) of a quota's ring.
export function ringTone(tone) {
  return RING_TONE[tone] ?? "work";
}

// A ring filled to `left` percent: what is left of a quota.
export function ringSvg(left) {
  const box = document.createElementNS(SVG, "svg");
  box.setAttribute("class", "ring");
  box.setAttribute("viewBox", "0 0 32 32");
  box.setAttribute("aria-hidden", "true");
  for (const name of ["ring-all", "ring-left"]) {
    const circle = document.createElementNS(SVG, "circle");
    circle.setAttribute("class", name);
    for (const [key, value] of [
      ["cx", 16],
      ["cy", 16],
      ["r", 14.5],
      ["pathLength", 100],
    ]) {
      circle.setAttribute(key, value);
    }

    if (name === "ring-left") {
      circle.setAttribute("stroke-dasharray", "100 100");
    }

    box.append(circle);
  }

  setRingLeft(box, left);

  return box;
}

// Fills the ring in `box` to `left` percent, from where it was.
export function setRingLeft(box, left) {
  const offset = String(100 - Math.max(0, Math.min(100, left)));
  box.querySelector(".ring-left").setAttribute("stroke-dashoffset", offset);
}
