// The documents, each of one group, whose members alone may read it.
export class Documents {
  #members;
  #byId = new Map();

  constructor(members) {
    this.#members = members;
  }

  save(document) {
    this.#byId.set(document.id, document);
  }

  delete(id) {
    this.#byId.delete(id);
  }

  // The documents `user` may read whose text holds `words`, the one changed last first.
  search(user, words) {
    const groups = this.#members.groupsOf(user);
    const wanted = words.toLowerCase();

    return [...this.#byId.values()]
      .filter((document) => groups.has(document.group))
      .filter((document) => document.text.toLowerCase().includes(wanted))
      .sort((a, b) => b.changed - a.changed);
  }
}
