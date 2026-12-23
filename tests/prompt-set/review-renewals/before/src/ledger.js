// What was charged. A run of the renewals that stopped half-way is started again from the top, so
// a charge whose reference is there already is not made twice.
export class Ledger {
  #charges = new Map();

  charge(customer, cents, day) {
    const reference = `${customer}/${day.slice(0, 7)}`;
    if (this.#charges.has(reference)) return false;

    this.#charges.set(reference, { customer, cents, day });

    return true;
  }

  get charges() {
    return [...this.#charges.values()];
  }
}
