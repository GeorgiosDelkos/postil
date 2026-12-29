import assert from "node:assert/strict";
import { test } from "node:test";

import { modelReports } from "./settings-requests.js";

// An agent that fails is served as failed, then as loading while it is tried again: each try is
// one failure more, not a first one.
test("an agent that keeps failing is asked again a few times only", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let requests = 0;
  t.mock.method(globalThis, "fetch", async () => {
    const loading = requests % 2 === 0;
    requests += 1;
    const report = { status: "ready", options: [], effort: { pro: null } };

    return { ok: true, text: async () => JSON.stringify({ loading, models: { A: report } }) };
  });
  const reports = modelReports({ onChange() {}, onError: assert.fail });
  reports.request({ enabledAgents: ["A"], customAgents: [] });

  for (let minute = 0; minute < 60; minute += 1) {
    for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
    t.mock.timers.tick(60_000);
  }

  // The first load and its failure, then a load and a failure for each of the six tries.
  assert.equal(requests, 14);
});
