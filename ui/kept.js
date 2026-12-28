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
// being sent; and when it was last answered (`answeredAt`, of `answers`).
const entries = new Map();
// How often another window's changes were read, by store and by entry.
const marks = new Map();
const listeners = [];
let answers = 0;
let reading = null;
let isFailing = false;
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
async function send(entry) {
  if (entry.isSending) return;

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
  void send(entry);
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
    isFailing = false;
    for (const entry of entries.values()) if (entry.changes.length > 0) void send(entry);
    if (isOther) tellListeners();
  } catch (error) {
    fail(error);
  }
}

// Reads it now and whenever the window is used again. `onChange` runs once others' changes were
// read, and `onError(text)` when nothing can be kept.
export function followKept({ onChange, onError }) {
  listeners.push(onChange);
  tellError = onError;
  window.addEventListener("focus", () => void readKept());

  return readKept();
}
