// The categories in the database. `db` offers `get(id)` and `put(id, record)`, both async.
export class Store {
  #db;

  constructor(db) {
    this.#db = db;
  }

  async insert({ id, name, parent }) {
    let path = [id];
    if (parent !== null) {
      const above = await this.#db.get(parent);
      if (above === undefined) throw new Error(`${id}: no category ${parent}`);

      path = [...above.path, id];
    }

    await this.#db.put(id, { name, path });
  }
}
