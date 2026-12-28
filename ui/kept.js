// What the engineer wrote and did not send, and the files they ticked Viewed: kept by Postil for
// all its windows (`api/kept`, src/kept.rs), as the page's own storage is not shared between them.
//
// An entry reads at once as this window has it, and a change of it is a function of what it holds,
// so it can be made again on what another window put there meanwhile. The functions change nothing
// they are given.

import { errorText } from "./dom.js";
import { fetchJson, postJson } from "./hub-load.js";

// By `idOf(store, key)`: the `text` Postil has, null for none, as last read; the `changes` it does
// not have yet; the `value` they make of it, or undefined until it is asked for; whether one is
// being sent, and `sent`, which resolves once that ended; and when it was last answered
// (`answeredAt`, of `answers`).
const entries = new Map();
// How often another window's changes were read, by store and by entry.
const marks = new Map();
const listeners = [];
let answers = 0;
let reading = null;
let isFailing = false;
// The entries another window was posting when last looked at, and what looks at them next.
const watched = new Set();
let watching = null;
// This window's posts under way, by what `claimKept` names them.
const claims = new Set();
// How long after its start a post another window has under way counts as one that never ended, its
// window closed: longer than GitHub is waited for.
const POST_TAKES = 180_000;
const LOOK_EVERY = 2000;
const SOON = 1000;
let tellError = () => {};

const idOf = (store, key) => `${store}\n${key}`;

function entryOf(store, key) {
  const id = idOf(store, key);
  if (!entries.has(id)) {
    entries.set(id, {
      store,
      key,
      text: null,
      changes: [],
      value: undefined,
      isSending: false,
      sent: null,
      answeredAt: 0,
    });
  }

  return entries.get(id);
}

function valueOf(entry) {
  if (entry.value === undefined) {
    const kept = entry.text === null ? null : JSON.parse(entry.text);
    entry.value = entry.changes.reduce((value, change) => change(value), kept);
  }

  return entry.value;
}

const textOf = (value) => (value === null ? null : JSON.stringify(value));

function takeText(entry, text) {
  entry.text = text;
  entry.value = undefined;
}

// Another window changed `entry`, which holds `text` now.
function takeOthers(entry, text) {
  takeText(entry, text);
  markOthers(entry);
}

function markOthers(entry) {
  for (const name of [entry.store, idOf(entry.store, entry.key)]) {
    marks.set(name, (marks.get(name) ?? 0) + 1);
  }
}

function tellListeners() {
  for (const listener of listeners) listener();
}

// Said once, until it works again: each letter typed would say so.
function fail(error) {
  if (!isFailing) tellError(`What you write is not being kept: ${errorText(error)}`);
  isFailing = true;
}

// Sends the changes of `entry`, one call at a time: those made meanwhile go together after it.
function send(entry) {
  if (!entry.isSending) entry.sent = sendAll(entry);
}

async function sendAll(entry) {
  entry.isSending = true;
  const { store, key } = entry;
  try {
    while (entry.changes.length > 0) {
      const sent = entry.changes.length;
      const change = { store, key, was: entry.text, now: textOf(valueOf(entry)) };
      const { done, text } = await postJson("api/kept", change);
      isFailing = false;
      entry.answeredAt = ++answers;
      if (done) {
        entry.changes.splice(0, sent);
        takeText(entry, text);
      } else {
        takeOthers(entry, text);
        tellListeners();
        watchPosts();
      }
    }
  } catch (error) {
    fail(error);
  } finally {
    entry.isSending = false;
  }
}

// What `store` holds under `key`, or null.
export const keptValue = (store, key) => {
  const entry = entries.get(idOf(store, key));

  return entry ? valueOf(entry) : null;
};

// Everything `store` holds, by key.
export function keptValues(store) {
  const own = [...entries.values()].filter((entry) => entry.store === store);

  return new Map(own.map((entry) => [entry.key, valueOf(entry)]).filter(([, each]) => each));
}

// Makes `change`, from what the entry holds, or null, to what it is to hold, or null for nothing.
export function changeKept(store, key, change) {
  const entry = entryOf(store, key);
  const value = change(valueOf(entry));
  entry.changes.push(change);
  entry.value = value;
  send(entry);
}

// A number that is another one once this window read what others made of `store`, or of its entry
// `key` alone: what was drawn for the last one is drawn again.
export const keptMark = (store, key = null) =>
  marks.get(key === null ? store : idOf(store, key)) ?? 0;

// Reads what the other windows changed, and sends again what could not be sent.
export function readKept() {
  reading ??= readNow().finally(() => {
    reading = null;
  });

  return reading;
}

async function readNow() {
  const began = answers;
  try {
    const stores = await fetchJson("api/kept");
    const now = new Map();
    for (const [store, kept] of Object.entries(stores)) {
      for (const [key, text] of kept) {
        entryOf(store, key);
        now.set(idOf(store, key), text);
      }
    }

    let isOther = false;
    for (const [id, entry] of entries) {
      const text = now.get(id) ?? null;
      // An answer that came since is newer than this one.
      if (entry.isSending || entry.answeredAt > began || entry.text === text) continue;

      takeOthers(entry, text);
      isOther = true;
    }
    const unsent = [...entries.values()].filter(({ changes }) => changes.length > 0);
    // What could not be sent may fail again, which was said.
    if (unsent.length === 0) isFailing = false;
    unsent.forEach(send);
    if (isOther) tellListeners();
  } catch (error) {
    fail(error);
  } finally {
    watchPosts();
  }
}

// Resolves once nothing is being sent.
export const keptSettled = () => Promise.all([...entries.values()].map(({ sent }) => sent));

// A name no other window gives.
export const newId = () => crypto.getRandomValues(new Uint32Array(3)).join("-");

const isElsewhere = (value) =>
  Boolean(value?.posting) &&
  !claims.has(value.posting.by) &&
  Date.now() - value.posting.at < POST_TAKES;

// Whether another window is posting what `store` holds under `key`.
export const isPostedElsewhere = (store, key) => isElsewhere(keptValue(store, key));

// Holds what `store` keeps under `key`, an object, for this window to post: rejects when another
// one is posting it, or changed what this one shows. `releaseKept` ends it.
export async function claimKept(store, key) {
  const shown = keptMark(store, key);
  await keptSettled();
  await readKept();
  if (isPostedElsewhere(store, key)) throw new Error("another window is posting it");
  if (keptMark(store, key) !== shown) {
    throw new Error("another window changed it: read it again before you post it");
  }

  const posting = { by: newId(), at: Date.now() };
  claims.add(posting.by);
  // One that came first keeps it.
  changeKept(store, key, (kept) => (isElsewhere(kept) ? kept : { ...kept, posting }));
  await keptSettled();
  if (isPostedElsewhere(store, key)) throw new Error("another window is posting it");
}

// Ends the post this window has under way, if any, and makes `change` as `changeKept` does.
export function releaseKept(store, key, change) {
  changeKept(store, key, (kept) => {
    if (!kept?.posting || !claims.has(kept.posting.by)) return change(kept);

    const { posting: _, ...rest } = kept;

    return change(rest);
  });
}

// While another window posts, what comes of it is looked for: it takes the words away, or leaves
// them, and one that closed meanwhile leaves its mark, which holds nothing once it is old.
function watchPosts() {
  clearTimeout(watching);
  let isOver = false;
  for (const entry of watched) {
    if (isElsewhere(valueOf(entry))) continue;

    watched.delete(entry);
    if (valueOf(entry)?.posting) {
      markOthers(entry);
      isOver = true;
    }
  }
  for (const entry of entries.values()) if (isElsewhere(valueOf(entry))) watched.add(entry);
  if (watched.size > 0) watching = setTimeout(() => void readKept(), LOOK_EVERY);
  if (isOver) tellListeners();
}

// Reads it now and whenever the window is used again. `onChange` runs once others' changes were
// read, and `onError(text)` when nothing can be kept.
export function followKept({ onChange, onError }) {
  listeners.push(onChange);
  tellError = onError;
  window.addEventListener("focus", () => {
    void readKept();
    // What was typed last in the window just left may still have been on its way.
    setTimeout(() => void readKept(), SOON);
  });

  return readKept();
}
