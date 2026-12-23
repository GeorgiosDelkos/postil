// The documents, each of one group, whose members alone may read it.
export class Documents {
  #members;
  #byId = new Map();
  // What each search found, by the groups searched, until a document changes.
  #found = new Map();

  constructor(members) {
    this.#members = members;
  }

  save(document) {
    this.#byId.set(document.id, document);
    this.#found.clear();
  }

  delete(id) {
    this.#byId.delete(id);
    this.#found.clear();
  }

  // The documents `user` may read whose text holds `words`, the one changed last first.
  search(user, words) {
    const wanted = words.toLowerCase();
    const groups = this.#members.groupsOf(user);
    const key = JSON.stringify([[...groups].sort(), wanted]);
    const kept = this.#found.get(key);
    if (kept) return [...kept];

    const found = [...this.#byId.values()]
      .filter((document) => groups.has(document.group))
      .filter((document) => document.text.toLowerCase().includes(wanted))
      .sort((a, b) => b.changed - a.changed);
    this.#found.set(key, found);

    return [...found];
  }
}
