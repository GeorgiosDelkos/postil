// A cache that keeps the `max` entries used last, each for at most `ttl` ms when one is given.
export class Lru {
  #max;
  #ttl;
  #now;
  // The entries, the one used longest ago first.
  #entries = new Map();

  constructor(max, { ttl = Infinity, now = Date.now } = {}) {
    this.#max = max;
    this.#ttl = ttl;
    this.#now = now;
  }

  get size() {
    return this.#entries.size;
  }

  get(key) {
    const entry = this.#entries.get(key);
    if (entry === undefined) return undefined;

    if (entry.expires <= this.#now()) {
      this.#entries.delete(key);

      return undefined;
    }

    this.#entries.delete(key);
    this.#entries.set(key, entry);

    return entry.value;
  }

  set(key, value) {
    this.#entries.delete(key);
    this.#entries.set(key, { value, expires: this.#now() + this.#ttl });
    if (this.#entries.size > this.#max) {
      this.#entries.delete(this.#entries.keys().next().value);
    }
  }
}
