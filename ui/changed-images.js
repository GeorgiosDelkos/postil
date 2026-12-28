// An image a pull request changes, as it was and as it is (`GET /api/hub/pull/image`), for its
// page (pr-brief.js) to show in place of saying that it is no text.

import { el, errorText, plainButton } from "./dom.js";
import { written } from "./unseen.js";

// The names the route reads as images (src/site/image_routes.rs, `Kind`).
const IMAGE = /\.(?:png|jpe?g|gif|webp|avif|svg)$/iu;
// Read at a time: each asks GitHub up to three times, on workers other reads of GitHub need too.
const AT_ONCE = 2;
// The images kept, and the boxes of them, the last asked for first to stay.
const KEPT = 12;

// The sides `file` (patch.js, `parsePatch`) has a picture on, each `{ name, path, isBefore }`: none
// when it is no image, or only its name or its mode changed. `file.from` is where it was before.
export function imageSides({ path, from, status, binary, hunks }) {
  if (!IMAGE.test(path) || (!binary && hunks.length === 0)) return [];

  const before = { name: "Before", path: from ?? path, isBefore: true };
  const after = { name: "After", path, isBefore: false };
  if (status === "added") return [{ ...after, name: "New" }];
  if (status === "deleted") return [{ ...before, name: "Deleted" }];

  return IMAGE.test(before.path) ? [before, after] : [after];
}

// `bytes` as a size in words, in the units a file manager on a Mac counts in.
export function sizeText(bytes) {
  if (bytes < 1000) return `${bytes} B`;
  if (bytes < 999_500) return `${Math.round(bytes / 1000)} KB`;

  return `${(bytes / 1_000_000).toFixed(1)} MB`;
}

const kept = new Map();
const boxes = new Map();
const waiting = [];
let reading = 0;

function readNext() {
  if (reading >= AT_ONCE || waiting.length === 0) return;

  reading += 1;
  waiting
    .shift()()
    .finally(() => {
      reading -= 1;
      readNext();
    });
}

async function fetchImage(route) {
  const response = await fetch(route);
  if (!response.ok) {
    // A 422 is of the picture itself, as it is at its commit: asked again it says the same.
    throw Object.assign(new Error(await response.text()), { isFinal: response.status === 422 });
  }

  const blob = await response.blob();
  // The page's policy lets an image come from the app or from such an address, and no other.
  const address = await new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.addEventListener("load", () => resolve(reader.result));
    reader.addEventListener("error", () => reject(reader.error));
    reader.readAsDataURL(blob);
  });

  return { address, bytes: blob.size };
}

// The image at `route`, read once: one that could not be read is asked for again.
function imageAt(route) {
  if (kept.has(route)) return kept.get(route);

  const read = new Promise((resolve, reject) => {
    waiting.push(() => fetchImage(route).then(resolve, reject));
  });
  kept.set(route, read);
  if (kept.size > KEPT) kept.delete(kept.keys().next().value);
  read.catch(() => {
    if (kept.get(route) === read) kept.delete(route);
  });
  readNext();

  return read;
}

// The pictures of `file`, side by side, or null when it has none. `routeOf(side)` is where one of
// `imageSides` is read, which happens once they come in sight. The same box for the same pictures,
// so they stay as they are when the page is drawn again.
export function changedImages(file, routeOf) {
  const sides = imageSides(file);
  if (sides.length === 0) return null;

  const routes = sides.map(routeOf);
  const key = JSON.stringify(routes);
  const known = boxes.get(key);
  boxes.delete(key);
  const box = known ?? boxOf(sides, routes);
  boxes.set(key, box);
  if (boxes.size > KEPT) boxes.delete(boxes.keys().next().value);

  return box;
}

function boxOf(sides, routes) {
  const box = el("div", "changed-images");
  const inSight = new IntersectionObserver((entries) => {
    if (!entries.some(({ isIntersecting }) => isIntersecting)) return;

    inSight.disconnect();
    for (const { read } of figures) void read();
  });
  const figures = sides.map((side, at) => figureOf(side, routes[at], box));
  box.append(...figures.map(({ node }) => node));
  inSight.observe(box);

  return box;
}

function figureOf({ name, path }, route, box) {
  const node = el("figure", "changed-image");
  const says = el("span", "brief-quiet", "Reading…");
  const caption = el("figcaption");
  caption.append(el("strong", "", name), says);
  const place = el("div", "changed-image-place");
  node.append(caption, place);

  async function read() {
    const isFocused = place.contains(document.activeElement);
    says.textContent = "Reading…";
    place.replaceChildren();
    try {
      const { address, bytes } = await imageAt(route);
      const image = el("img");
      image.alt = `${name}: ${written(path)}`;
      image.src = address;
      await image.decode();
      // An SVG is as large as it is drawn, and may have no size of its own.
      const isDrawn = /\.svg$/iu.test(path);
      image.classList.toggle("is-drawn", isDrawn);
      const size = isDrawn ? "" : `${image.naturalWidth} × ${image.naturalHeight} · `;
      says.textContent = `${size}${sizeText(bytes)}`;
      place.append(wholeButton(image, box));
    } catch (error) {
      says.textContent = "";
      const isDamaged = error instanceof DOMException;
      const why = isDamaged ? "it is damaged" : errorText(error);
      place.append(el("span", "brief-quiet", `Not shown: ${why}`));
      if (isDamaged || error.isFinal) return;

      const again = plainButton("button", "Try again");
      again.addEventListener("click", () => void read());
      place.append(again);
    }

    const button = place.querySelector("button");
    button.dataset.focusKey = `brief-image:${route}`;
    if (isFocused && document.activeElement === document.body) {
      button.focus({ preventScroll: true });
    }
  }

  return { node, read };
}

// The picture as a button that shows both sides in their own size, one above the other, or
// fitted beside each other again.
function wholeButton(image, box) {
  const button = plainButton("changed-image-whole");
  button.title = "Show in full size, or fitted";
  button.append(image);
  button.setAttribute("aria-pressed", String(box.classList.contains("is-whole")));
  button.addEventListener("click", () => {
    const isWhole = box.classList.toggle("is-whole");
    for (const each of box.querySelectorAll(".changed-image-whole")) {
      each.setAttribute("aria-pressed", String(isWhole));
    }
    button.scrollIntoView({ block: "nearest" });
  });

  return button;
}
