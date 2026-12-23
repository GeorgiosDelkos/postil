import { parseRow } from "./row.js";

// Saves each line of `text` as a category in `store`, and returns how many there were.
export async function importCategories(store, text) {
  let count = 0;
  for (const line of text.split("\n")) {
    if (line.trim() === "") continue;

    await store.insert(parseRow(line));
    count += 1;
  }

  return count;
}
