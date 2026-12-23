import { can } from "./permissions.js";

const ACTION = { GET: "read", PUT: "write", DELETE: "delete" };

export async function handle(db, request, next) {
  if (!(await can(db, request.user, ACTION[request.method]))) return { status: 403 };

  return next(request);
}
