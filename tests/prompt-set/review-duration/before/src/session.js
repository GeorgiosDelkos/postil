import { parseDuration } from "./duration.js";

// A new session of `user`, which ends `config.sessionLifetime` after `now` (Unix ms).
export function openSession(config, user, now = Date.now()) {
  const lifetime = parseDuration(config.sessionLifetime);

  return { user, openedAt: now, endsAt: now + lifetime * 1000 };
}

export function isOpen(session, now = Date.now()) {
  return now < session.endsAt;
}
