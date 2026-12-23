// A cache that keeps the `max` entries used last.
export class Lru {
  #max;
  // The entries, the one used longest ago first.
  #entries = new Map();

  constructor(max) {
    this.#max = max;
  }

  get size() {
    return this.#entries.size;
  }

  get(key) {
    if (!this.#entries.has(key)) return undefined;

    const value = this.#entries.get(key);
    this.set(key, value);

    return value;
  }

  set(key, value) {
    this.#entries.delete(key);
    this.#entries.set(key, value);
    if (this.#entries.size > this.#max) {
      this.#entries.delete(this.#entries.keys().next().value);
    }
  }
}
