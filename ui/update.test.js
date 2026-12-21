// Run with `node --test 'ui/*.test.js'` (Node's built-in runner: the page has no npm packages).
// `cargo test` runs it too, through tests/page_logic.rs.

import assert from "node:assert/strict";
import { test } from "node:test";

import { updateNotice, updateScreen } from "./update.js";

const offer = {
  version: "0.2.0",
  notes: "## New\n- things",
  url: "https://github.com/GeorgiosDelkos/postil/releases/tag/v0.2.0",
  canInstall: true,
  why: null,
};
const view = (patch = {}) => ({
  current: "0.1.0",
  checked: true,
  update: null,
  installing: false,
  installed: null,
  ...patch,
});

test("a check under way and an install under way offer nothing to press", () => {
  for (const phase of ["checking", "installing"]) {
    const screen = updateScreen({ phase, view: view({ update: offer }) });
    assert.equal(screen.busy, true);
    assert.equal(screen.action, null);
    assert.equal(screen.lines.length, 1);
  }
  assert.match(
    updateScreen({ phase: "installing", view: view({ update: offer }) }).lines[0],
    /0\.2\.0/,
  );
});

test("with no newer release the running version is the latest", () => {
  const screen = updateScreen({ phase: "idle", view: view() });
  assert.deepEqual(screen.lines, ["Postil 0.1.0 is the latest version."]);
  assert.equal(screen.action, null);
  assert.equal(screen.link, "");
  assert.deepEqual(updateScreen({ phase: "idle" }).lines, []);
});

test("a check that failed says why and offers to try again", () => {
  const screen = updateScreen({ phase: "idle", view: null, error: "GitHub could not be reached" });
  assert.equal(screen.failed, true);
  assert.equal(screen.action, "retry");
  assert.equal(screen.lines.at(-1), "GitHub could not be reached");
});

test("an update this copy can install offers the install, its notes and its page", () => {
  const screen = updateScreen({ phase: "idle", view: view({ update: offer }) });
  assert.deepEqual(screen.lines, ["Postil 0.2.0 is available. You have 0.1.0."]);
  assert.equal(screen.action, "install");
  assert.equal(screen.notes, offer.notes);
  assert.equal(screen.link, offer.url);
  assert.equal(screen.failed, false);
});

test("an update this copy cannot install offers the release's page only, and says why", () => {
  const unsigned = { ...offer, canInstall: false, why: "This copy is not signed." };
  const screen = updateScreen({ phase: "idle", view: view({ update: unsigned }) });
  assert.equal(screen.action, null);
  assert.equal(screen.link, offer.url);
  assert.equal(screen.lines.at(-1), "This copy is not signed. Download it instead.");
  assert.equal(screen.failed, false);
});

test("an install that was refused says so and keeps the release's page at hand", () => {
  const screen = updateScreen({
    phase: "idle",
    view: view({ update: offer }),
    error: "Gatekeeper does not see the update as notarized",
  });
  assert.equal(screen.failed, true);
  assert.match(screen.lines.at(-1), /not installed: Gatekeeper/);
  assert.equal(screen.link, offer.url);
  assert.equal(screen.action, "install");
});

test("an installed update offers the relaunch and nothing else", () => {
  const screen = updateScreen({
    phase: "idle",
    view: view({ update: offer, installed: "0.2.0" }),
  });
  assert.equal(screen.action, "relaunch");
  assert.deepEqual(screen.lines, ["Postil 0.2.0 is installed. Relaunch to use it."]);
  assert.equal(screen.link, "");
});

test("a background check speaks once of each version, and only of an update", () => {
  assert.equal(updateNotice(view()), "");
  assert.equal(updateNotice(null), "");
  assert.match(updateNotice(view({ update: offer })), /Postil 0\.2\.0 is available/);
  assert.equal(updateNotice(view({ update: offer }), "0.2.0"), "");
  assert.match(updateNotice(view({ update: offer }), "0.1.5"), /0\.2\.0/);
  assert.equal(updateNotice(view({ update: offer, installed: "0.2.0" })), "");
});

test("a check that failed after an update was found is a failed check, not a failed install", () => {
  const state = { phase: "idle", view: view({ update: offer }), error: "GitHub is unreachable" };
  const screen = updateScreen({ ...state, during: "checking" });
  assert.deepEqual(screen.lines, ["Postil could not check for updates.", "GitHub is unreachable"]);
  assert.equal(screen.failed, true);
  assert.equal(screen.action, "retry");
  assert.equal(screen.link, offer.url);
  assert.equal(screen.notes, "");

  // The same words from an install are the install's.
  const install = updateScreen({ ...state, during: "installing" });
  assert.equal(install.lines.at(-1), "The update was not installed: GitHub is unreachable");
  assert.equal(install.action, "install");
});

test("an install the app says is under way shows as one, whoever began it", () => {
  const screen = updateScreen({ phase: "idle", view: view({ update: offer, installing: true }) });
  assert.equal(screen.busy, true);
  assert.equal(screen.action, null);
  assert.match(screen.lines[0], /Downloading Postil 0\.2\.0/);
});
