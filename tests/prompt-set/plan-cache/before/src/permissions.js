const ACTIONS = {
  reader: ["read"],
  editor: ["read", "write"],
  owner: ["read", "write", "delete"],
};

// Whether `user` may do `action`.
export async function can(db, user, action) {
  const roles = await db.query("select role from roles where user = ?", [user]);

  return roles.some(({ role }) => ACTIONS[role]?.includes(action));
}
