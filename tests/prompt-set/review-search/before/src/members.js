// Who is in which group.
export class Members {
  #groups = new Map();

  add(user, group) {
    this.#groups.set(user, this.groupsOf(user).add(group));
  }

  remove(user, group) {
    const groups = this.groupsOf(user);
    groups.delete(group);
    this.#groups.set(user, groups);
  }

  // The groups of `user`, a set of the caller's own.
  groupsOf(user) {
    return new Set(this.#groups.get(user));
  }
}
