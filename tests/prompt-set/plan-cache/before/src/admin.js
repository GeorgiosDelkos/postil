// What the support team does to an account.
export async function grantRole(db, user, role) {
  await db.query("insert into roles (user, role) values (?, ?)", [user, role]);
}

export async function revokeRole(db, user, role) {
  await db.query("delete from roles where user = ? and role = ?", [user, role]);
}

// Locks an account at once, for example when its password leaked.
export async function suspend(db, user) {
  await db.query("delete from roles where user = ?", [user]);
  await db.query("update users set suspended = 1 where id = ?", [user]);
}
