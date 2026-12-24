// The page's own choices, kept between launches (`localStorage`).

export function readChoice(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function saveChoice(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // A choice not kept is asked for again; nothing else depends on it.
  }
}
