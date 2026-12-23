// Keeps one value per key, as the database does: each call takes a moment, and what `get` gives
// is a copy.
export class Store {
  #values = new Map();

  async get(key) {
    await null;

    return structuredClone(this.#values.get(key) ?? null);
  }

  async put(key, value) {
    await null;
    if (value === null) this.#values.delete(key);
    else this.#values.set(key, structuredClone(value));
  }
}
