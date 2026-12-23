#!/usr/bin/env node
// Prints every profile in a folder as `id<tab>name`, for the monthly newsletter.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const folder = process.argv[2] ?? "data/profiles";
for (const file of readdirSync(folder).toSorted()) {
  const profile = JSON.parse(readFileSync(join(folder, file), "utf8"));
  console.log(`${profile.id}\t${profile.name}`);
}
