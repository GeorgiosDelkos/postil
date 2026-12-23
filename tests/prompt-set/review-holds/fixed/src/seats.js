import { randomUUID } from "node:crypto";

import { seatKey } from "./keys.js";
import { locked } from "./locks.js";

const HOLD_MS = 10 * 60 * 1000;

// The seats of the shows. A seat is free (nothing stored), held for a buyer until a time, or sold.
export class Seats {
  #store;
  #now;
  // The holds made, the one that ends first at the front.
  #ending = [];

  constructor(store, now = Date.now) {
    this.#store = store;
    this.#now = now;
  }

  // Holds the seat for `buyer`. Gives the hold, or null when the seat is not free.
  hold(show, seat, buyer) {
    const key = seatKey(show, seat);

    return locked(key, async () => {
      if (await this.#store.get(key)) return null;

      const hold = { id: randomUUID(), buyer, until: this.#now() + HOLD_MS };
      await this.#store.put(key, hold);
      this.#ending.push({ key, id: hold.id, until: hold.until });

      return hold;
    });
  }

  // Gives `buyer` ten more minutes from now. Gives the hold, or null when it is not theirs.
  extend(show, seat, buyer) {
    const key = seatKey(show, seat);

    return locked(key, async () => {
      const hold = await this.#store.get(key);
      if (hold?.buyer !== buyer || hold.sold || hold.until <= this.#now()) return null;

      hold.until = this.#now() + HOLD_MS;
      await this.#store.put(key, hold);
      this.#ending.push({ key, id: hold.id, until: hold.until });

      return hold;
    });
  }

  // Sells the seat to `buyer`, who must hold it. Gives whether it was sold.
  sell(show, seat, buyer) {
    const key = seatKey(show, seat);

    return locked(key, async () => {
      const hold = await this.#store.get(key);
      if (hold?.buyer !== buyer || hold.sold || hold.until <= this.#now()) return false;

      await this.#store.put(key, { ...hold, sold: true });

      return true;
    });
  }

  // Frees the seats whose hold is over. Runs every few seconds.
  async sweep() {
    while (this.#ending[0]?.until <= this.#now()) {
      const { key, id } = this.#ending.shift();
      await locked(key, async () => {
        const seat = await this.#store.get(key);
        // Sold since, or held by someone else since.
        if (seat?.id !== id || seat.sold || seat.until > this.#now()) return;

        await this.#store.put(key, null);
      });
    }
  }
}
