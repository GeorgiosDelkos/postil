---
name: verify
description: Run Postil from this checkout as a user would, in a real browser page, and show the evidence (output and screenshots). Use to confirm that a change works in the app, not only in tests, without a signed-in agent or any of the engineer's own config.
---

# Verify a change in the running app

`verify.sh` builds this checkout's site with a small HTTP front (`serve.rs`, compiled in a
copy of the tree under `target/verify/`, never in the crate), starts it on its own port, and
drives the page with Playwright's WebKit from `tests/e2e`. The instance has its own `HOME`,
config dir (`XDG_CONFIG_HOME`) and project, a clean environment, and a search path holding
only `node`, `git` and the system's folders. The copy drops Postil's Homebrew fallback, so no
agent installed on the machine is found. The only agents are fake ones (`fake-agent.mjs`):
`Fake` (replies), `FakeEdit` (writes `VERIFY.md`), `FakeAsk` (asks a question) and
`FakeHold` (works until stopped). Nothing reads the engineer's settings, sessions, tokens or keys.

## Commands

From the repository root, outside the sandbox (`stop` must see every process it started):

```sh
(cd tests/e2e && npm ci --ignore-scripts && npx --no-install playwright-core install webkit)  # once
.claude/skills/verify/verify.sh build          # after each Rust change; ui/ is served live
.claude/skills/verify/verify.sh start          # a new sample repository; or: start DIR
.claude/skills/verify/verify.sh drive SCRIPT.js   # or: ... drive - < SCRIPT.js
.claude/skills/verify/verify.sh stop           # always, also after a failure
```

`start DIR` opens a clone of DIR's commits (no uncommitted changes, no remote at all), so
nothing is written to DIR. `stop` asks Postil to close, then signals what is left. It checks
that no process of the instance survives before it deletes the state.

`VERIFY_PORT` (default 17561) and `VERIFY_STATE` (default `target/verify`) let two
instances run side by side. A script is the body of an async function of `page` (Playwright,
with the project drawn), `shot(name)`, `api(path, init)` (a site route, fetched as the page
does), `log` and `sleep`. Open the Hub and take a screenshot:

```js
await page.locator("#toggle-hub").click();
await page.locator("#hub").waitFor({ state: "visible" });
await shot("hub");
```

Send a note to the fake agent, wait for its run, and show it in the Run tab:

```js
const note = { path: "src/main.rs", lines: { start: 2, end: 2 }, snippet: '    println!("hello");', body: "Say hello" };
const { body } = await api("api/notes", { method: "POST", body: JSON.stringify(note) });
await api("api/run", { method: "POST", body: JSON.stringify({ notes: [body.notes[0].id] }) });
const live = ["starting", "running", "waiting", "cancelling"];
for (let i = 0; i < 50 && live.includes((await api("api/run")).body?.status); i++) await sleep(200);
const run = (await api("api/run")).body;
log(run.status, run.entries.find((entry) => entry.kind === "message")?.text);
await page.locator("#tab-run").click();
await page.getByText("Done", { exact: true }).filter({ visible: true }).first().waitFor();
await shot("after-run");
```

To use another fake agent, pick it as the agent in Settings.

## Evidence to show

- The commands run, each with its output (`drive` prints what the script logged).
- Each screenshot's path (`target/verify/shots/<name>.png`, kept after `stop`); open and
  look at it before saying it shows the change.
- Anything under "the page said:" (errors thrown, failed requests), and the end of
  `target/verify/server.log` when something failed.
