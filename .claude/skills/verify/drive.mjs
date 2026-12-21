// Drives the running instance's page in Playwright's WebKit (tests/e2e's playwright-core): opens
// it, runs one script, prints what the script logged, the screenshots it took and what the
// page said went wrong, and closes it. Run through `verify.sh drive`, which sets VERIFY_STATE.
//
// The script is the body of an async function of { page, shot, api, log, sleep }:
// - shot(name) saves a screenshot as $VERIFY_STATE/shots/<name>.png and prints its path;
// - api(path, init) fetches one of the site's routes from the page, as the page does, and
//   returns { status, body };
// - log(...values) prints values.

import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import process from "node:process";

const state = process.env.VERIFY_STATE;
const root = process.env.VERIFY_ROOT;
const [file] = process.argv.slice(2);
if (!state || !root || !file) {
  process.stderr.write("usage: verify.sh drive SCRIPT.js (or - for stdin)\n");
  process.exit(2);
}

const require = createRequire(join(root, "tests/e2e/package.json"));
const { webkit } = require("playwright-core");
const body = readFileSync(file === "-" ? 0 : resolve(file), "utf8");
const url = readFileSync(join(state, "url"), "utf8").trim();

const browser = await webkit.launch();
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
page.setDefaultTimeout(10_000);

// What the page said went wrong, printed after the script.
const said = [];
page.on("console", (message) => {
  if (message.type() === "error") said.push(`console: ${message.text()}`);
});
page.on("pageerror", (error) => said.push(`thrown: ${error.message}`));
page.on("response", async (response) => {
  if (response.status() < 400) return;
  const text = await response.text().catch(() => "");
  said.push(`${response.status()} ${new URL(response.url()).pathname}: ${text.slice(0, 300)}`);
});

// The window's stand-ins (src/shell.rs): its IPC, and its calls of runChanged and hubChanged
// on each event the server sends.
await page.addInitScript(() => {
  window.ipc = { postMessage() {} };
  new EventSource("events").onmessage = (event) =>
    event.data === "hub" ? window.postil?.hubChanged?.() : window.postil?.runChanged?.();
});
await page.goto(url);

const log = (...values) =>
  console.log(
    values.map((v) => (typeof v === "string" ? v : JSON.stringify(v, null, 1))).join(" "),
  );
const shot = async (name) => {
  const path = join(state, "shots", `${name}.png`);
  await page.screenshot({ path });
  log(`screenshot: ${path}`);

  return path;
};
const api = (path, init) =>
  page.evaluate(
    async ([path, init]) => {
      const response = await fetch(path, init);
      const text = await response.text();
      try {
        return { status: response.status, body: JSON.parse(text) };
      } catch {
        return { status: response.status, body: text };
      }
    },
    [path, init],
  );
const sleep = (ms) => page.waitForTimeout(ms);

let failed = false;
try {
  // Ready once the project is drawn: its name in the repository pill, and its files listed.
  await page.waitForFunction(
    () =>
      document.getElementById("repo-name")?.textContent.trim() &&
      document.querySelector("#files [data-path]"),
  );
  const run = new (async () => {}).constructor("page", "shot", "api", "log", "sleep", body);
  const result = await run(page, shot, api, log, sleep);
  if (result !== undefined) log(result);
} catch (error) {
  failed = true;
  log(`FAILED: ${error.message ?? error}`);
  await shot("failure").catch(() => {});
}

if (said.length) log("--- the page said:", ...said);
await browser.close();
process.exit(failed ? 1 : 0);
