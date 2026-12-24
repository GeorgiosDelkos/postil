// What a drawn Markdown text links to on the page: the repository's files, its images, and the
// headings of the text itself.

import { el, plainButton, scrollSmoothly } from "./dom.js";
import { fileTarget, resolveRelativePath } from "./markdown-targets.js";

// How the page finds and opens the files an agent's text names, set once at start (app.js):
// `resolve(path)` gives the repository's path for one an agent wrote, or null, and
// `open(path, line)` shows it in the code pane. Null in a page with no project, and in tests.
let fileLinks = null;
// Counts the changes of what `resolve` answers: a view drawn before the last one is drawn
// whole again when it is next filled, so its buttons are for the files there are now.
export let fileLinksVersion = 0;

export function setFileLinks(links) {
  fileLinks = links;
  fileLinksVersion += 1;
}

// Says that the repository's files changed, or that another repository is open.
export function fileLinksChanged() {
  fileLinksVersion += 1;
}

// The file of the repository `written` names, as `{ path, line, anchor }`, or null.
// When `basePath` is set, relative paths (`./`, `../`, bare names, or `/root`) resolve from
// `basePath`'s directory first; explicit relative/rooted paths never fall back to basename
// search so `./missing.md` cannot open an unrelated file in another directory. A path that
// holds the whole of a file's own, as one under the repository's root does, still opens it.
// Without `basePath`, as in an agent's reply, every way of writing a file is looked up.
// A link's address (`link`) is read as `imageFile` reads an image's: `%20` for a space, and
// a space written as itself (`[a](<my notes.md>)`) is part of the name.
export function fileNamed(written, basePath = null, { link = false } = {}) {
  if (!fileLinks) return null;

  let candidate = written;
  let anchor = null;
  const hash = written.indexOf("#");
  if (hash > 0 && !/^#L\d+(?:-L?\d+)?$/.test(written.slice(hash))) {
    candidate = written.slice(0, hash);
    anchor = written.slice(hash + 1) || null;
  }

  const target = fileTarget(candidate, { spaces: link });
  if (!target) return null;

  // Decoded only once the line is read off, so `%3A` and `%23` are part of the name, never
  // a line number.
  let name = target.path;
  if (link) {
    try {
      name = decodeURIComponent(name);
    } catch {
      // Not percent-encoded after all: the name as written.
    }
  }

  const path = pathNamed(name, basePath);

  return path ? { path, line: target.line, anchor } : null;
}

// The repository's path for `written`, a path alone, as `fileNamed` finds it; or null.
function pathNamed(written, basePath) {
  if (basePath) {
    const rel = resolveRelativePath(basePath, written);
    if (rel && fileLinks.resolve(rel) === rel) return rel;
  }

  const found = fileLinks.resolve(written);
  const explicit = /^(?:\.{1,2}\/|\/)/.test(written);
  const whole = written.startsWith("/") && found && written.endsWith(`/${found}`);

  return !basePath || !explicit || whole ? found : null;
}

// A button that reads as part of the text and opens `file` in the code pane.
export function fileButton(file) {
  const button = plainButton("md-file");
  button.title = file.line
    ? `Open ${file.path} at line ${file.line}`
    : file.anchor
      ? `Open ${file.path}#${file.anchor}`
      : `Open ${file.path}`;
  button.addEventListener("click", (event) => {
    event?.stopPropagation?.();
    if (file.anchor) fileLinks?.open(file.path, file.line, file.anchor);
    else fileLinks?.open(file.path, file.line);
  });

  return button;
}

// A button that jumps to an in-document heading anchor (`#section`).
export function anchorButton(rawHref, ctx, title = `Jump to ${rawHref}`) {
  const anchor = rawHref.slice(1);
  const button = plainButton("md-file md-anchor");
  button.title = title;
  button.setAttribute("data-md-href", rawHref);
  button.addEventListener("click", (event) => {
    event?.stopPropagation?.();
    if (ctx.onAnchor) ctx.onAnchor(anchor);
    else scrollToMarkdownAnchor(ctx.view, anchor);
  });

  return button;
}

// The image files the page draws, by how their names end: those `GET /api/image` serves
// (src/site/image_routes.rs).
const IMAGE_FILE = /\.(?:png|jpe?g|gif|webp|avif|svg)$/i;

// The image file of the repository the address `href` of a file's image names, or null. The
// address is one as GitHub takes them: `%20` for a space, and a `?query` or `#fragment` that
// is no part of the file's name (`pic.png?raw=true`, `logo.png#gh-dark-mode-only`). An
// address with a scheme or a host names no file, and neither does one the repository's
// index does not know.
function imageFile(href, basePath) {
  let written = href.replace(/[?#].*$/s, "");
  try {
    written = decodeURIComponent(written);
  } catch {
    // Not percent-encoded after all: the name as written.
  }

  if (!written || /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(written)) return null;

  const path = pathNamed(written, basePath);

  return path && IMAGE_FILE.test(path) ? path : null;
}

// An image a Markdown file shows (`part`, an `image` of ui/markdown.js): the file of the
// repository its address names, found as a link's file is, drawn from `GET /api/image`.
// One that names no image file here, and one the app will not serve (missing, too large,
// not an image by its bytes), is its label, as an image of any other address is; so is
// every image of a view that draws no files (`ctx.images`).
export function imageNode(part, ctx, label) {
  const path = ctx.images && fileLinks ? imageFile(part.href, ctx.basePath) : null;
  if (!path) return label();

  const image = el("img", "md-image");
  image.alt = part.alt;
  image.loading = "lazy";
  image.decoding = "async";
  // Not to be dragged out of the page as a file, or onto its own text.
  image.draggable = false;
  if (part.width) image.width = part.width;
  if (part.height) image.height = part.height;
  image.addEventListener("error", () => image.replaceWith(label()), { once: true });
  image.src = `api/image?path=${encodeURIComponent(path)}`;

  return image;
}

function decodeAnchor(raw) {
  let text = String(raw ?? "").replace(/^#/, "");
  try {
    text = decodeURIComponent(text);
  } catch {
    // Keep raw text when percent-encoding is malformed.
  }
  return text.trim().toLowerCase();
}

// Scrolls to the heading inside `view` whose `data-md-anchor` matches `rawAnchor`, opening
// what is folded over it. Returns whether a matching heading was found.
export function scrollToMarkdownAnchor(view, rawAnchor, scroller = null) {
  const slug = decodeAnchor(rawAnchor);
  if (!slug || !view?.querySelectorAll) return false;

  for (const heading of view.querySelectorAll("[data-md-anchor]")) {
    if (heading.getAttribute("data-md-anchor") !== slug) continue;

    // One inside a closed `<details>` has no place on the page until that is open.
    for (let above = heading.parentNode; above && above !== view; above = above.parentNode) {
      if (above.tagName === "DETAILS") above.open = true;
    }

    if (scroller) {
      const targetTop =
        scroller.scrollTop +
        heading.getBoundingClientRect().top -
        scroller.getBoundingClientRect().top -
        16;
      scrollSmoothly(scroller, Math.max(0, targetTop));
    } else {
      const reduce = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
      heading.scrollIntoView?.({ behavior: reduce ? "auto" : "smooth", block: "start" });
    }

    return true;
  }

  return false;
}
