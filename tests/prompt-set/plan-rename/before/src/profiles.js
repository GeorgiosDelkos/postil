import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const fileOf = (folder, id) => join(folder, `${id}.json`);

export async function saveProfile(folder, profile) {
  if (!profile.name) throw new Error("a profile needs a name");

  const { id, name, bio = "" } = profile;
  await writeFile(fileOf(folder, id), JSON.stringify({ id, name, bio }));
}

export async function loadProfile(folder, id) {
  return JSON.parse(await readFile(fileOf(folder, id), "utf8"));
}
