// The log of a check that failed, read when the reviewer asks for it and shown under its row
// (hub-review-stage.js), so that why it failed is told without leaving the page.

import { pill } from "./cockpit-parts.js";
import { el, errorText } from "./dom.js";
import { fetchJson } from "./hub-load.js";

// The closed logs that are kept, the first first to go: one may be 48 KiB.
const LOGS_KEPT = 20;

// By job: `{ isOpen, text, error, isReading, scroll, box, top }`, `box` where it is drawn now and
// `top` where that was when it was opened. A job that ran again is another one.
const logs = new Map();

// The id of the GitHub Actions job `url` leads to, or null: no other check's log can be read.
export function jobOf(url) {
  return /\/actions\/runs\/\d+\/job\/(\d+)/.exec(url ?? "")?.[1] ?? null;
}

// The log of the failed `check` of pull request `item`: `{ button, box }`, what opens it and where
// it shows, or null when Postil cannot read it.
export function checkLog(item, check) {
  const job = jobOf(check.detailsUrl);
  if (!job) return null;

  const key = `${item.repoPath}\n${job}`;
  const log = logs.get(key) ?? { isOpen: false, text: null, error: null, scroll: null };
  log.name = check.name;
  log.job = job;

  const box = el("div", "check-log");
  log.box = box;
  const toggle = () => {
    log.isOpen = !log.isOpen;
    logs.set(key, log);
    forgetOldest();

    if (log.isOpen && log.text === null) void read(item, job, log);
    show();
    reveal(log);
    log.top = topOf(log);
  };
  const button = pill("", toggle, { key: `check-log:${job}` });
  const show = () => {
    button.lastChild.textContent = log.isOpen ? "Hide log" : "Show log";
    button.setAttribute("aria-expanded", String(log.isOpen));
    button.setAttribute("aria-label", `${button.textContent} of ${check.name}`);
    fill(log);
  };
  show();

  return { button, box };
}

function forgetOldest() {
  const closed = [...logs].filter(([, log]) => !log.isOpen);
  for (const [key] of closed.slice(0, -LOGS_KEPT)) logs.delete(key);
}

async function read(item, job, log) {
  if (log.isReading) return;

  log.isReading = true;
  log.error = null;
  const query = new URLSearchParams({ repo: item.repoPath, number: item.number, job });
  try {
    log.text = (await fetchJson(`api/hub/pull/check-log?${query}`)).log;
  } catch (error) {
    log.error = errorText(error);
  }

  log.isReading = false;
  const isWhereItWas = Math.abs(topOf(log) - log.top) < 2;
  fill(log);
  // Whoever scrolled on meanwhile is not brought back.
  if (isWhereItWas) reveal(log);
}

// Brings an opened `log` into view, clear of the dock.
function reveal({ isOpen, box }) {
  if (isOpen) box.scrollIntoView({ block: "nearest" });
}

const topOf = ({ box }) => box.getBoundingClientRect().top;

// Draws `log` where it is shown now, the page having been drawn again since it was asked for.
function fill(log) {
  const { box } = log;
  box.hidden = !log.isOpen;
  if (!log.isOpen) {
    box.replaceChildren();

    return;
  }

  if (log.text === null) {
    const says = log.error ? `The log could not be read: ${log.error}` : "Reading the log…";
    box.replaceChildren(el("p", "brief-quiet", says));

    return;
  }

  const text = el("pre", "check-log-text");
  text.tabIndex = 0;
  text.dataset.focusKey = `check-log-text:${log.job}`;
  text.setAttribute("role", "region");
  text.setAttribute("aria-label", `Log of ${log.name}`);
  text.append(...linesOf(log.text));
  text.addEventListener("scroll", () => (log.scroll = text.scrollTop));
  box.replaceChildren(text);
  // Once it is on the page: what is not there does not scroll.
  requestAnimationFrame(() => (text.scrollTop = log.scroll ?? errorIn(text)));
}

// How far `text` is scrolled to show its last error at the bottom, under what led to it, and a few
// lines of what came after.
function errorIn(text) {
  const error = [...text.querySelectorAll(".check-log-error")].at(-1);
  if (!error) return text.scrollHeight;

  const under = error.getBoundingClientRect().bottom - text.getBoundingClientRect().top;

  return under - text.clientHeight * 0.75;
}

// The lines of `text`, those GitHub Actions marks as errors told apart.
function linesOf(text) {
  if (text.trim() === "") return ["The log is empty."];

  return text.split(/^(##\[error\].*)$/m).map((part) => {
    const error = part.startsWith("##[error]") ? part.slice("##[error]".length) : null;

    return error === null ? part : el("span", "check-log-error", error);
  });
}
