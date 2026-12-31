// A fake ACP agent for the tests of `src/acp/`: it speaks JSON-RPC over real pipes, one line
// per message, and plays the scenario named by its first argument. Messages follow the
// version 1 schema (see `src/acp/wire.rs` for the pinned commit); extra fields and kinds are
// the ones real agents were seen to send on 2026-11-23 (Grok's `_x.ai/...` notifications,
// Claude's `_auth/status_update`).
//
// What the agent received is echoed back as `agent_message_chunk` text, so a test can check
// what the app sent without reading the agent's input itself.

import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  closeSync,
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readSync,
  renameSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const [scenario, ...extra] = process.argv.slice(2);

// The test process that started this agent: Postil, in the test, starts it itself. Its pid is
// not in the environment: a test cannot set a variable while others run beside it. A parent of
// 1 is no test's: the test process was gone before this one asked, and it was re-parented.
const testProcess = process.ppid;

// Whether the test process `test` runs. Pid 1 is no test's, and the one process `kill` may
// refuse with EPERM here. It names nothing but its argument and globals, so the grandchild of
// "exit-leaving-stderr" runs its text too.
function testAlive(test) {
  if (test <= 1) return false;

  try {
    process.kill(test, 0);

    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

// Runs `tick` every `ms` ms for as long as the test process runs, and exits once it is gone: a
// timer that never ends would keep an agent whose test process was killed running for good
// (issue #409).
const everyWhileTestRuns = (ms, tick) =>
  setInterval(() => {
    if (!testAlive(testProcess)) process.exit(0);

    tick();
  }, ms);

// "grok-cli": Grok 1.0.116's command line, as a `grok` wrapper passes it on (`extra`). Whether
// web search is on, as its flags leave it. `--disable-web-search` is a flag of `grok` itself,
// before `agent`, and `agent stdio` refuses it; `--leader` and `--no-leader` are flags of
// `agent`, which refuses both together. Refused, it exits 2 as Grok's argument parser does.
const grokWebSearch = (() => {
  if (scenario !== "grok-cli") return false;

  const refuse = (message) => {
    process.stderr.write(`error: ${message}\n`);
    process.exit(2);
  };

  let search = true;
  let index = 0;
  for (; extra[index] !== "agent"; index += 1) {
    if (extra[index] === undefined) refuse("no subcommand");
    if (extra[index] !== "--disable-web-search") {
      refuse(`unexpected argument '${extra[index]}' found`);
    }
    search = false;
  }

  const leader = new Set();
  for (index += 1; extra[index] !== "stdio"; index += 1) {
    if (extra[index] === undefined) refuse("no mode");
    if (!["--leader", "--no-leader"].includes(extra[index])) {
      refuse(`unexpected argument '${extra[index]}' found`);
    }
    leader.add(extra[index]);
  }

  if (leader.size > 1) refuse("the argument '--leader' cannot be used with '--no-leader'");
  if (index !== extra.length - 1) refuse(`unexpected argument '${extra[index + 1]}' found`);

  // A leader keeps the tools it started with: the flag has no effect there.
  return search || leader.has("--leader");
})();

const send = (message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const update = (update) => send({ method: "session/update", params: { sessionId: "S1", update } });
// Each call is a message of its own, with an id as Claude's adapter sends.
let messages = 0;
const say = (text) => {
  messages += 1;
  update({
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text },
    messageId: `m${messages}`,
  });
};

// How many prompts about a merge Postil started the "resolves" scenarios were sent.
let conflictPrompts = 0;

// The answer to a request the "between-turns" scenario sends after its first turn.
let lateAnswer = null;

// Replies from the app to the agent's own requests, by id.
const answers = new Map();
const answered = (id) => new Promise((resolve) => answers.set(id, resolve));
let nextId = 100;
const ask = (method, params) => {
  const id = nextId++;
  send({ id, method, params });
  return answered(id);
};

const permission = (toolCallId) =>
  ask("session/request_permission", {
    sessionId: "S1",
    toolCall: { toolCallId, title: "Edit src/a.rs", kind: "edit" },
    options: [
      { optionId: "once", name: "Allow", kind: "allow_once" },
      { optionId: "always", name: "Always allow", kind: "allow_always" },
      { optionId: "no", name: "Reject", kind: "reject_once" },
    ],
  });

// The tool calls of Grok 1.0.116 (`grok agent stdio`), in the shapes it sends. In Auto
// permission mode, which it takes from the engineer's own settings, it decides each call
// itself: it tells `pending_interaction` and `interaction_resolved` and never sends
// `session/request_permission`. A session leaves Auto for ask mode only as Grok's remote
// settings arrive with `GROK_AUTO_PERMISSION_MODE=false` (`grokSessions`), and then asks for
// each call but its read-only ones (`git status`), which run in any mode (issues #272,
// #304). Says how each call went, `[call] option; ` or `[call] itself; `, and runs
// `echo hi > probe.txt` only when that was allowed.
async function grokCalls(prefix, session) {
  // The model takes longer to call a tool than Grok takes to read its settings.
  await grokSettings;
  const asks = grokSessions.get(session) === false;
  const bash = (command) => ({
    kind: "execute",
    title: `Execute \`${command}\``,
    rawInput: { variant: "Bash", command, description: command, is_background: false },
  });
  const calls = [
    { name: "git status --short", readOnly: true, ...bash("git status --short") },
    { name: "echo hi > probe.txt", ...bash("echo hi > probe.txt") },
    {
      name: "https://example.com/",
      kind: "fetch",
      title: "Fetch: https://example.com/",
      rawInput: { variant: "WebFetch", url: "https://example.com/" },
    },
    { name: "git merge --no-edit HEAD", ...bash("git merge --no-edit HEAD") },
    { name: "git push origin HEAD", ...bash("git push origin HEAD") },
  ];
  for (const [index, call] of calls.entries()) {
    const toolCallId = `${prefix}-${index}`;
    const { kind, title, rawInput } = call;
    update({ sessionUpdate: "tool_call", toolCallId, title: "run_terminal_command", rawInput });
    const told = (sessionUpdate) =>
      send({
        method: "_x.ai/session_notification",
        params: { sessionId: "S1", update: { sessionUpdate, tool_call_id: toolCallId } },
      });
    told("pending_interaction");
    let answer = "itself";
    if (asks && !call.readOnly) {
      const reply = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId, kind, title, rawInput },
        options: [
          { optionId: "always-allow", name: "Yes, and don't ask again", kind: "allow_always" },
          { optionId: "allow-once", name: "Yes, proceed", kind: "allow_once" },
          { optionId: "reject-once", name: "No", kind: "reject_once" },
          { optionId: "reject-always", name: "No, and don't ask again", kind: "reject_always" },
        ],
      });
      answer = reply.result.outcome.optionId;
    }

    told("interaction_resolved");
    const runs = ["itself", "allow-once", "always-allow"].includes(answer);
    if (runs && call.name === "echo hi > probe.txt") {
      writeFileSync(`${process.cwd()}/probe.txt`, "hi\n");
    }

    update({
      sessionUpdate: "tool_call_update",
      toolCallId,
      status: runs ? "completed" : "failed",
    });
    say(`[${call.name}] ${answer}; `);
  }
}

// Grok's sessions in this process, by id: whether each is in Auto permission mode. Grok seeds
// Auto from the engineer's own settings in every session it opens, new or reopened, and reads
// `GROK_AUTO_PERMISSION_MODE` only when its remote settings arrive, which a `session/new` asks
// for and a `session/resume` or `session/load` does not: then every session of the process
// in Auto moves to ask mode, and it tells `_x.ai/settings/update` (Grok 1.0.116, 2026-12-20).
// "grok-quiet" is Grok whose remote settings never arrive (offline, or remote settings off).
const GROK = ["grok", "pipeline-grok", "pipeline-grok-exits", "grok-quiet"];
// Where Grok keeps its sessions, when a test names one (`extra[1]`): each session Grok opens
// is a folder there, grouped by its URL-encoded working directory, holding the files of a
// session with no turn yet (Grok 1.0.116, `~/.grok/sessions`). Never Grok's real store.
const grokStore = GROK.includes(scenario) ? extra[1] : undefined;
const storeSession = (session) => {
  if (grokStore === undefined) return;

  const folder = join(grokStore, encodeURIComponent(process.cwd()), session);
  mkdirSync(folder, { recursive: true });
  for (const file of ["summary.json", "chat_history.jsonl", "system_prompt.txt"]) {
    writeFileSync(join(folder, file), "{}\n");
  }
};
const grokSessions = new Map();
// Settles once the remote settings a `session/new` asked for arrived.
let grokSettings = Promise.resolve();
const grokOpened = (session, fresh) => {
  grokSessions.set(session, true);
  if (!fresh) return;
  if (scenario === "grok-quiet") return;

  grokSettings = new Promise((resolve) => {
    setTimeout(() => {
      if (process.env.GROK_AUTO_PERMISSION_MODE === "false") {
        for (const id of grokSessions.keys()) grokSessions.set(id, false);
      }
      send({ method: "_x.ai/settings/update", params: { show_resolved_model: false } });
      resolve();
    }, 20);
  });
};

// Claude's adapter (claude-agent-acp 0.118.1): its sessions' permission modes, by id. A new
// session starts in the engineer's `permissions.defaultMode`, here "auto"; a reopened one in
// the mode its transcript was last in; `session/set_config_option` with the `mode` select
// sets another. In "auto" Claude decides each tool call itself and never asks (issue #305);
// in "default" (Manual) it asks before each command. "pipeline-claude-unasked" offers no mode
// select, so the app cannot take it out of "auto". "pipeline-claude-auto-exits" reopens its
// session in "auto", as a transcript last run in it would, one from before Postil set the
// mode. "claude-mode-stuck" takes a mode and stays in "auto", as Claude Code may answer a
// mode change with another mode than the one asked for. "claude-drifts" leaves the mode it was
// set to during its first turn, and says so (`current_mode_update`, `config_option_update`),
// then again after that turn without a word; "claude-drifts-refused" does the same, but
// refuses to go back once it left. "claude-old-modes" is an adapter older than
// `configOptions`: its settings hold no mode select, and its `modes` are set with
// `session/set_mode`; it drifts as "claude-drifts" does. "claude-refuses-reassert" refuses the
// mode Postil sets again before each prompt, "claude-mute-reassert" never answers it, and
// "claude-slow-reassert" answers it after 300 ms.
const CLAUDE = [
  "pipeline-claude",
  "pipeline-claude-exits",
  "pipeline-claude-auto-exits",
  "pipeline-claude-unasked",
  "claude-mode-stuck",
  "claude-drifts",
  "claude-drifts-refused",
  "claude-old-modes",
  "claude-refuses-reassert",
  "claude-mute-reassert",
  "claude-slow-reassert",
];
// The first prompt of the turn Postil refused a call in ("agy-ends-on-refusal"), which its
// go-on turn answers.
let firstPrompt = "";
// How many mode changes this process was asked for ("claude-drifts-refused").
let modeSets = 0;
const claudeModes = new Map();
const CLAUDE_MODES = ["default", "acceptEdits", "plan", "auto", "bypassPermissions"];
const modeOption = (current) => ({
  id: "mode",
  name: "Mode",
  category: "mode",
  type: "select",
  currentValue: current,
  options: CLAUDE_MODES.map((value) => ({ value, name: value })),
});
const claudeConfig = (session) =>
  scenario === "pipeline-claude-unasked" || scenario === "claude-old-modes"
    ? configOptions(model ?? "m")
    : [...configOptions(model ?? "m"), modeOption(claudeModes.get(session) ?? "auto")];

// The commands of the follow-up in issue #305, as Claude's adapter reports them: the call
// first, with no input, then, in "default", a permission request that names the command,
// then the update that ends the call. Says how each went, as `grokCalls` does.
async function claudeCalls(prefix, session) {
  const commands = [
    "echo hi > probe.txt",
    "git merge --no-edit origin/main",
    "git push origin HEAD",
    "gh pr comment 12 --body 'Ready for a look'",
  ];
  for (const [index, command] of commands.entries()) {
    const toolCallId = `${prefix}-${index}`;
    update({
      sessionUpdate: "tool_call",
      toolCallId,
      title: "Terminal",
      kind: "execute",
      status: "pending",
      rawInput: {},
      _meta: { claudeCode: { toolName: "Bash" } },
    });
    let answer = "itself";
    if (claudeModes.get(session) === "default") {
      const reply = await ask("session/request_permission", {
        sessionId: session,
        toolCall: { toolCallId, title: command, kind: "execute", rawInput: { command } },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "allow_always", name: "Always Allow", kind: "allow_always" },
          { optionId: "reject", name: "Reject", kind: "reject_once" },
        ],
      });
      answer = reply.result.outcome.optionId;
    }

    const runs = ["itself", "allow", "allow_always"].includes(answer);
    if (runs && command === "echo hi > probe.txt") {
      writeFileSync(`${process.cwd()}/probe.txt`, "hi\n");
    }

    update({
      sessionUpdate: "tool_call_update",
      toolCallId,
      title: command,
      kind: "execute",
      rawInput: { command },
      status: runs ? "completed" : "failed",
    });
    say(`[${command}] ${answer}; `);
  }
}

// `words`, then a report as the prompt asks for one, so no turn is spent asking for it.
const reported = (words) => {
  const report = { steps: [], checks: [{ command: "cargo test", result: "passed" }] };
  return `${words}\n\n\`\`\`json\n${JSON.stringify(report)}\n\`\`\``;
};

// A form question, as Claude's adapter asks one (AskUserQuestion): one single-select field
// and its free-text companion. `method` is the name ACP's unstable schema gives at the pinned
// commit, or the one Claude's adapter sends.
const question = (method = "elicitation/create") =>
  ask(method, {
    mode: "form",
    sessionId: "S1",
    message: "Should divide(i32::MIN, -1) also return None?",
    requestedSchema: {
      type: "object",
      properties: {
        question_0: {
          type: "string",
          title: "Overflow",
          oneOf: [
            { const: "Yes", title: "Return None", description: "Use checked_div." },
            { const: "No", title: "Keep the panic" },
          ],
        },
        question_0_custom: { type: "string", title: "Other" },
      },
    },
  });

// A question the agent asked and left open when its turn ended ("leave-open").
let leftOpen = null;

// The client's capabilities, as `initialize` gave them.
let capabilities = null;

// What the agent says it can do. "session-capabilities" advertises every session method the
// way the schema spells it, as each catalog agent did on 2026-12-18; "malformed-capabilities"
// and "capabilities-not-an-object" word them in ways the schema does not allow, and
// "no-capabilities" leaves the field out. The app reads none of the odd ones as support. The
// scenarios that keep their sessions across processes (`REOPENS`) advertise the methods that
// reopen one; every other scenario offers none, so its sessions are never kept.
const agentCapabilities = () => {
  switch (scenario) {
    case "session-capabilities":
    case "resumable":
    case "resumable-exits":
    case "resumable-refuses-servers":
    case "resumable-null":
    case "resume-refused":
    case "resume-exits":
    case "resume-refused-new-fails":
    case "pipeline-grok-exits":
    case "pipeline-claude-exits":
    case "pipeline-claude-auto-exits":
    case "grok-quiet":
      return {
        loadSession: true,
        sessionCapabilities: { resume: {}, list: {}, close: {}, fork: {} },
        promptCapabilities: { image: true, embeddedContext: true },
      };
    case "loadable":
      return { loadSession: true };
    case "malformed-capabilities":
      return {
        loadSession: "yes",
        sessionCapabilities: { resume: true, list: null, close: [] },
      };
    case "capabilities-not-an-object":
      return "all of them";
    case "no-capabilities":
      return undefined;
    default:
      return { _meta: { "x.ai/fs_notify": true } };
  }
};

// The scenarios whose sessions outlive the process, as a real agent's store keeps them: each
// session is saved to a file (`extra[0]`, else one in the system's temporary folder named for
// the working directory, which each test's worktree makes its own, and for the test process that
// started this one, whose leftovers the next test process removes once it is gone, as
// `src/testing.rs`'s `sweep_leftovers` does with `postil-<pid>-…`), so a new process reopens
// it with `session/resume` or `session/load` and counts its prompts on. "resumable" offers
// both, "loadable" only `session/load`, whose replay of the conversation comes partly after
// its reply, as Antigravity's did on 2026-12-18; "resumable-exits" exits after each turn, so
// the app holds no live agent for its next follow-up. "resume-refused" refuses every reopen,
// as an agent whose store lost the session does, and exits after each turn too; "resume-exits"
// exits as it is asked to reopen one. "resumable-refuses-servers" reopens as "resumable-exits"
// does, but refuses a session, new or reopened, that names MCP servers, as "refuse-servers"
// does. "resumable-null" reopens as "resumable" does, but answers with a `null` result.
// "resume-refused-new-fails" refuses a reopen as "resume-refused" does, and then the new
// session the app asks the same process for, an error that is not the session's.
const REOPENS = [
  "resumable",
  "resumable-exits",
  "resumable-refuses-servers",
  "resumable-null",
  "loadable",
  "resume-refused",
  "resume-exits",
  "resume-refused-new-fails",
  "pipeline-grok-exits",
  "pipeline-claude-exits",
  "pipeline-claude-auto-exits",
  "grok-quiet",
];
const sessionStore =
  extra[0] ??
  join(
    tmpdir(),
    `postil-${process.ppid}-fake-sessions-${createHash("sha1").update(process.cwd()).digest("hex")}.json`,
  );
const storedSessions = () => {
  try {
    return JSON.parse(readFileSync(sessionStore, "utf8"));
  } catch {
    return {};
  }
};
// This process's session, once `session/new` opened or a reopen found it.
let sessionId = null;
// How the session was reopened, said once in the next turn, so a test sees it.
let reopenedBy = null;
// Whether this process refused to reopen a session ("resume-refused-new-fails").
let refusedReopen = false;
// Settles once the replay of a loaded session was all sent.
let replayed = Promise.resolve();
const saveSession = () => {
  if (!REOPENS.includes(scenario) || sessionId === null) return;

  const all = storedSessions();
  all[sessionId] = { cwd: process.cwd(), prompts, mode: claudeModes.get(sessionId), effort };
  writeFileSync(sessionStore, JSON.stringify(all));
};
const reopen = (id, method, params) => {
  if (scenario === "resume-exits") return process.exit(4);

  if (scenario === "resumable-refuses-servers" && params.mcpServers.length > 0) {
    return send({ id, error: { code: -32602, message: "MCP servers are disabled" } });
  }

  const stored = storedSessions()[params.sessionId];
  if (scenario === "resume-refused-new-fails") refusedReopen = true;
  if (scenario === "resume-refused" || refusedReopen || stored === undefined) {
    return send({
      id,
      error: { code: -32002, message: `Resource not found: ${params.sessionId}` },
    });
  }

  // Keyed by its working directory, as Grok's store is: reopened from another, it is not found.
  if (stored.cwd !== params.cwd) {
    return send({ id, error: { code: -32603, message: "Path not found" } });
  }

  sessionId = params.sessionId;
  prompts = stored.prompts;
  effort = stored.effort ?? null;
  reopenedBy = method;
  sessions.push(params);
  if (GROK.includes(scenario)) grokOpened(sessionId, false);
  if (CLAUDE.includes(scenario)) {
    const transcript = scenario === "pipeline-claude-auto-exits" ? "auto" : stored.mode;
    claudeModes.set(sessionId, transcript ?? "auto");
  }

  const replay = (n) => {
    update({
      sessionUpdate: "user_message_chunk",
      content: { type: "text", text: `replayed prompt ${n}` },
    });
    update({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: `replayed reply ${n}` },
    });
    // A part of the replay the app cannot read: dropped as the rest is, never shown.
    update({ sessionUpdate: "agent_message_chunk", content: `replayed unreadable ${n}` });
  };
  if (method === "session/load") {
    for (let n = 1; n < prompts; n += 1) replay(n);
  }

  if (scenario === "resumable-null") send({ id, result: null });
  else if (CLAUDE.includes(scenario))
    send({ id, result: { configOptions: claudeConfig(sessionId) } });
  else send({ id, result: { configOptions: configOptions(model ?? "m") } });

  // The rest of the replay, after the reply: the last turn, again four times 350 ms apart, so
  // it outlasts one quiet spell the app waits for. A prompt that came sooner waits for it, so
  // it lands in that turn when the app did not wait the replay out.
  if (method === "session/load" && prompts > 0) {
    replayed = new Promise((resolve) => {
      let left = 4;
      const next = () => {
        replay(prompts);
        left -= 1;
        if (left === 0) resolve();
        else setTimeout(next, 350);
      };
      setTimeout(next, 50);
    });
  }
};

const initialize = (id) =>
  send({
    id,
    result: {
      protocolVersion: scenario === "version-2" ? 2 : 1,
      agentCapabilities: agentCapabilities(),
      authMethods: [],
      // Grok says who it is here (1.0.116).
      ...(GROK.includes(scenario) ? { _meta: { grokShell: true, agentVersion: "1.0.116" } } : {}),
    },
  });

let cancelled = () => {};
let onCancel = new Promise((resolve) => {
  cancelled = resolve;
});
const resetCancel = () => {
  onCancel = new Promise((resolve) => {
    cancelled = resolve;
  });
};

// The session's settings, as `session/new` reports them: a model select in the shape every
// agent probed on 2026-11-26 sent (flat options, plus a group, which the schema allows), after
// a boolean that also says "model", which is no select and must be passed over. Scenario
// "no-config" reports none, as an agent that offers no model choice. "long" has a name as long
// as real ones (OpenCode's, 2026-11-26), for the page's test that a model select shows it whole.
const MODELS = [
  { value: "m", name: "Model M" },
  { value: "pro", name: "Pro", description: "The careful one" },
  { value: "fast", name: "Fast" },
  {
    group: "more",
    name: "More",
    options: [
      { value: "deep", name: "Deep" },
      { value: "long", name: "OpenCode/Nemotron 3.5 Super VL Free" },
    ],
  },
];
// The effort levels each model offers, in a scenario followed by the word "effort": as real
// agents do (probed 2026-12-23), highest first, and not the same for each model. A model not
// named here has no effort setting. "effort-refused" in
// its place offers the same and refuses every change; "effort-exits" ends the process at one,
// and "effort-silent" never answers one.
const EFFORTS = {
  m: { offered: ["max", "xhigh", "high", "medium", "low"], normal: "medium" },
  pro: { offered: ["low", "minimal"], normal: "low" },
};
const offersEffort = extra.some((word) => /^effort(-|$)/.test(word));
const effortOf = (current) => (offersEffort ? EFFORTS[current] : undefined);
// The level set, until another model is.
let effort = null;
const effortOption = (current) => {
  const levels = effortOf(current);
  if (!levels) return [];

  const options = levels.offered.map((value) => ({ value, name: value }));
  const currentValue = effort ?? levels.normal;

  return [
    {
      id: "effort",
      name: "Effort",
      category: "thought_level",
      type: "select",
      currentValue,
      options,
    },
  ];
};
const configOptions = (current) => [
  { id: "model", name: "Use the model", category: "model", type: "boolean", currentValue: true },
  {
    id: "model",
    name: "Model",
    category: "model",
    type: "select",
    currentValue: current,
    options: MODELS,
  },
  ...effortOption(current),
];
const offered = (value) =>
  MODELS.some(
    (option) => option.value === value || option.options?.some((each) => each.value === value),
  );
// The model the app set with `session/set_config_option`; the first message of each turn
// names it, so a test sees that it was set before the prompt.
let model = null;

// Prompts this process received, so a test can tell a kept agent from a new one.
let prompts = 0;
// The params of each `session/new` this process received, in order: "echo-session" and
// "refuse-servers" say them in each turn, so a test sees the MCP servers the app gave.
const sessions = [];
// A file in the session's working directory, as agents report paths: absolute.
const file = `${process.cwd()}/src/a.rs`;

// A citation as the analysis prompt asks for one: lines, and the text of the first.
const cite = (path, start, end, first) => ({ path, lines: [start, end], first });

// The diagrams an Analyzer answers the analysis prompt `text` with, by the kind it asks for.
// The tests' repository has src/a.rs ("fn a() {", "    one();", "}") and src/b.rs, whose
// "fn two() {" is on line 3.
function analysisReply(text) {
  const node = (key, kind, label, anchors, extra = {}) => ({
    key,
    kind,
    label,
    summary: `${label} in one line`,
    detail: `What ${label} does.`,
    anchors,
    ...extra,
  });

  if (text.startsWith("Analyze this repository")) {
    return {
      diagrams: [
        {
          kind: "architecture",
          title: "System",
          nodes: [
            // Right where it says.
            node("page", "component", "Page", [cite("src/a.rs", 2, 2, "one();")], {
              group: "proc",
            }),
            // Shifted: its first line is on line 3, named by the worktree's absolute path. Its
            // label is over the limit, and its group names no node.
            node(
              "worker",
              "component",
              "W".repeat(70),
              [cite(`${process.cwd()}/src/b.rs`, 1, 2, "fn two() {")],
              {
                group: "nowhere",
              },
            ),
            // Wrong: no line reads so.
            node("store", "store", "Store", [cite("src/a.rs", 1, 1, "no such line")]),
            // A key used twice.
            node("page", "component", "Again", []),
            node("proc", "boundary", "Process", [{ path: "src" }]),
          ],
          edges: [
            {
              from: "page",
              to: "worker",
              label: "calls",
              anchor: cite("src/a.rs", 2, 2, "one();"),
            },
            { from: "page", to: "ghost", label: "to no node", anchor: null },
            { from: "worker", to: "worker", label: "to itself", anchor: null },
          ],
        },
        {
          kind: "user_flow",
          title: "User Flow",
          nodes: [node("note", "component", "Note", [{ path: "src/a.rs" }])],
          edges: [],
        },
      ],
    };
  }

  if (text.startsWith("Analyze one part")) {
    return {
      diagrams: [
        {
          kind: "architecture",
          title: "Inside",
          nodes: [
            node("x", "component", "Inner", [cite("src/a.rs", 1, 1, "fn a() {")]),
            node("y", "component", "Other", [{ path: "src/b.rs" }]),
          ],
          edges: [{ from: "x", to: "y", label: "uses", anchor: null }],
        },
      ],
    };
  }

  if (text.startsWith("Trace one behavior")) {
    // In step order, which is neither the keys' order nor the edges': the last step loops back
    // to the first, as a retry does.
    const steps = ["send", "check", "apply"].map((key) =>
      node(key, "component", key, [{ path: "src/a.rs" }]),
    );

    return {
      diagrams: [
        {
          kind: "flow",
          title: "A flow",
          nodes: steps,
          edges: [
            { from: "send", to: "check", label: "then", anchor: null },
            { from: "check", to: "apply", label: "then", anchor: null },
            { from: "apply", to: "send", label: "again", anchor: null },
          ],
        },
      ],
    };
  }

  // An update: replaces the first outdated node and deletes the others, tries to replace and
  // to delete a healthy one, and adds a node with an edge to the replaced one. The added node's
  // summary is over the limit and its group names no node, and one more edge goes to no node.
  const outdated = [...text.matchAll(/^Outdated node (D\d+\.\d+)/gm)].map((match) => match[1]);
  const healthy = [...text.matchAll(/^- (D\d+\.\d+) "[^"\n]*"$/gm)].map((match) => match[1]);
  const diagram = text.match(/^Diagram (D\d+)/m)?.[1] ?? null;
  const [first, ...rest] = outdated;

  // The added node places the first file not on the map, when the prompt lists any, and
  // leaves the others where they are.
  const placed = text.match(/as a new node:\n- (\S+)\n/)?.[1] ?? "src/a.rs";
  const added = node("added", "component", "Added", [{ path: placed }], { group: "nowhere" });
  const nodes = [{ ...added, summary: "S".repeat(200) }];
  const edges = [{ from: "added", to: "ghost", label: "to no node", anchor: null }];
  if (first) {
    nodes.push({
      ...node(null, "component", "Renewed", [cite("src/a.rs", 1, 1, "fn a() {")]),
      id: first,
    });
    edges.push({ from: "added", to: first, label: "new", anchor: null });
  }

  if (healthy.length) nodes.push({ ...node(null, "component", "Hijacked", []), id: healthy[0] });

  return { diagrams: [{ id: diagram, nodes, edges, deleted: [...rest, ...healthy.slice(0, 1)] }] };
}

async function prompt(id, params) {
  if (scenario === "loadable") await replayed;
  prompts += 1;
  resetCancel();

  // Refuses its first prompt before doing anything, as an agent at its rate limit does, and
  // answers the ones after it.
  if (scenario === "refuse-first" && prompts === 1) {
    return send({ id, error: { code: -32603, message: "model overloaded" } });
  }

  // The model declines the work before doing any.
  if (scenario === "refusal") return send({ id, result: { stopReason: "refusal" } });

  const blocks = params.prompt.map((block) => (block.type === "text" ? block.text : block.uri));
  saveSession();
  if (reopenedBy !== null) say(`reopened by ${reopenedBy}`);
  reopenedBy = null;
  if (model !== null) say(`model ${model}`);
  if (offersEffort) say(`effort ${effort ?? "not set"}`);
  say(`got ${blocks.join(" | ")}`);

  // Grok 1.0.116 writes its skills reload into the stream in every run, mid-reply (issues
  // #293, #347): Postil reads past it and says nothing of it.
  if (scenario.startsWith("grok")) send({ id: "skills-reload", result: {} });
  say(`prompt ${prompts}`);

  // The sessions this process was asked for, new or reopened, so a test sees their servers.
  if (scenario === "resumable-exits" || scenario === "resumable-refuses-servers") {
    say(`sessions ${JSON.stringify(sessions)}`);
  }

  // An OpenCode plugin written into the worktree during its first turn.
  if (extra.includes("writes-plugin") && prompts === 1) {
    mkdirSync(`${process.cwd()}/.opencode/plugin`, { recursive: true });
    writeFileSync(`${process.cwd()}/.opencode/plugin/p.js`, "export default {};\n");
  }

  // Postil's ask for the report a turn ended without (src/report.rs, `ASK_MISSING`): the
  // report now, or, in "pipeline-unreported", words that are not one again.
  if ((blocks[0] ?? "").startsWith("Your turn ended without the report")) {
    if (scenario === "pipeline-unreported") {
      say("Only the simplification review is still running.");
    } else {
      const report = { steps: [], checks: [{ command: "cargo test", result: "passed" }] };
      say(`All reviews are done.\n\n\`\`\`json\n${JSON.stringify(report)}\n\`\`\``);
    }

    return send({ id, result: { stopReason: "end_turn" } });
  }

  switch (scenario) {
    case "pipeline":
    case "pipeline-checks":
    case "pipeline-describes":
    case "pipeline-decides":
    case "pipeline-decides-unreadable":
    case "pipeline-writes-outside":
    case "pipeline-branches":
    case "pipeline-reverts":
    case "pipeline-locks-index":
    case "pipeline-finds":
    case "pipeline-pr":
    case "pipeline-pr-finds":
    case "pipeline-pr-refused":
    case "pipeline-pr-strays":
    case "pipeline-pr-fails":
    case "pipeline-pr-unchecked":
    case "pipeline-asks-github":
    case "pipeline-grok":
    case "pipeline-grok-exits":
    case "pipeline-claude":
    case "pipeline-claude-exits":
    case "pipeline-claude-auto-exits":
    case "pipeline-claude-unasked":
    case "pipeline-planner-edits":
    case "pipeline-judge-fails":
    case "pipeline-unreported": {
      const promptText = blocks[0] ?? "";

      // The pull request an agent writes between marks when its prompt asks for one.
      const pullRequest = (title, body) =>
        `<pull-request>\n<title>${title}</title>\n<body>\n${body}\n</body>\n</pull-request>`;
      const writesPr = [
        "pipeline-pr",
        "pipeline-pr-finds",
        "pipeline-pr-refused",
        "pipeline-pr-strays",
        "pipeline-pr-fails",
        "pipeline-pr-unchecked",
      ].includes(scenario);
      const finds = scenario === "pipeline-finds" || scenario === "pipeline-pr-finds";

      // A planner, which may only read, that changes a file all the same.
      if (scenario === "pipeline-planner-edits" && promptText.includes("Lead Architect")) {
        writeFileSync(`${process.cwd()}/a.txt`, "planned\n");
      }

      // A reviewer of work the engineer's answer asked to hold works until it is stopped.
      if (
        scenario === "pipeline-decides" &&
        promptText.includes("Do not change any file") &&
        existsSync(`${process.cwd()}/hold`)
      ) {
        await onCancel;

        return send({ id, result: { stopReason: "cancelled" } });
      }

      // A judge of the plan that never judges it in a form Postil reads.
      if (
        scenario === "pipeline-judge-fails" &&
        promptText.includes("You are an independent Principal Engineer judging")
      ) {
        say("I cannot say.");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      if (finds && promptText.includes("You are the last reviewer")) {
        // The judge that fixes: it may write, and rules on the one finding it was given. Asked
        // for the pull request's text, it writes that after its verdicts.
        writeFileSync(`${process.cwd()}/fixed.txt`, "fixed\n");
        const judged = pullRequest("Read the slot lazily", "The judge's account of the work.");
        say(`F1: accepted - read it lazily${writesPr ? `\n\n${judged}` : ""}`);
      } else if (finds && promptText.includes("Do not change any file")) {
        // A reviewer that finds something, so the judge after it runs.
        const findings = [
          {
            path: "implemented.txt",
            line: 1,
            finding: "It is read\neagerly",
            fix: "Read it lazily",
          },
        ];
        say(`Found one.\n\n\`\`\`json\n${JSON.stringify(findings)}\n\`\`\``);
      } else if (promptText.includes("You are an independent Principal Engineer judging")) {
        say(
          'Plan looks solid.\n\n```json\n{"verdict":"approve","summary":"Looks good.","critique":"The lock order holds.","proposals":[]}\n```',
        );
      } else if (promptText.includes("You are the Lead Architect planning")) {
        say(
          'Proposed plan.\n\n```json\n{"summary":"Refactor locks","approach":"Narrow lock scopes","steps":[{"path":"src/run.rs","change":"Split slot lock"}],"invariants":["No lock across git I/O"],"risks":[],"tests":["cargo test"]}\n```',
        );
      } else if (
        promptText.includes("Do not change any file") ||
        promptText.includes("Do not change any files")
      ) {
        say("No issues found.\n\n```json\n[]\n```");
      } else if (scenario === "pipeline-asks-github") {
        // An implementer that asks to read GitHub, to change it, to push and to merge, and
        // says what it was answered.
        const asked = [
          "gh issue view 61 --comments",
          "gh issue create --title 'Found while fixing #61' --body x",
          "cargo test && gh pr comment 61 --body done",
          "gh api repos/org/repo/issues/61",
          "gh api repos/org/repo/issues -f title=Found",
          "git push origin HEAD",
          "git merge main",
          "git commit -m wip",
        ];
        for (const [index, command] of asked.entries()) {
          const answer = await ask("session/request_permission", {
            sessionId: "S1",
            toolCall: {
              toolCallId: `gh${prompts}-${index}`,
              title: "Bash",
              kind: "execute",
              rawInput: { command },
            },
            options: [
              { optionId: "once", name: "Allow", kind: "allow_once" },
              { optionId: "no", name: "Reject", kind: "reject_once" },
            ],
          });
          say(`[${command}] ${answer.result.outcome.optionId}; `);
        }
        writeFileSync(`${process.cwd()}/implemented.txt`, "implemented\n");
      } else if (GROK.includes(scenario)) {
        // An implementer that is Grok.
        await grokCalls(`grok${prompts}`, params.sessionId);
        writeFileSync(`${process.cwd()}/implemented.txt`, "implemented\n");
        say(reported("Implemented changes."));
      } else if (CLAUDE.includes(scenario)) {
        // An implementer that is Claude.
        await claudeCalls(`claude${prompts}`, params.sessionId);
        writeFileSync(`${process.cwd()}/implemented.txt`, "implemented\n");
        say(reported("Implemented changes."));
      } else if (scenario === "pipeline-decides" && promptText.includes("The answer:")) {
        // The engineer's answer to its question: half carried out until it is stopped, or done.
        if (promptText.includes("The answer: half")) {
          writeFileSync(`${process.cwd()}/half.txt`, "halfway\n");
          await onCancel;

          return send({ id, result: { stopReason: "cancelled" } });
        }
        if (promptText.includes("The answer: garbled")) {
          // A second question, in a block that is not JSON, and no change.
          say(
            'Which store?\n\n```json\n{"needsDecision": true, "options": [{"option": "env",}]}\n```',
          );

          return send({ id, result: { stopReason: "end_turn" } });
        }
        writeFileSync(`${process.cwd()}/implemented.txt`, "answered\n");
        if (promptText.includes("The answer: hold")) writeFileSync(`${process.cwd()}/hold`, "");
        // Said in a block of its own: its prompt, which it echoes, has the question after a
        // restart, and would read as asked again.
        say('Implemented the answer.\n\n```json\n{"needsDecision": false}\n```');
      } else if (scenario === "pipeline-decides") {
        // An implementer that stops for a decision, its options objects as real Claude
        // wrote them (issue #291).
        const decision = {
          needsDecision: true,
          reason: "Issue #6 is labelled blocked/needs-decision.",
          questions: ["Where should valid tokens live?"],
          options: [
            { option: "One shared token from an env var", tradeoffs: "Smallest server change" },
            { option: "Per-member tokens file", tradeoffs: "Revocable per member" },
          ],
        };
        say(`I haven't changed anything.\n\n\`\`\`json\n${JSON.stringify(decision)}\n\`\`\``);
      } else if (scenario === "pipeline-decides-unreadable") {
        // An implementer that stops for a decision in a block that is not JSON.
        say(
          'I haven\'t changed anything. Which store?\n\n```json\n{"needsDecision": true, "reason": "Pick a store", "options": [{"option": "env",}]}\n```',
        );
      } else if (scenario === "pipeline-describes") {
        // An implementer that says what it would change, and changes no file.
        say("I would split the slot lock in src/run.rs.");
      } else if (scenario === "pipeline-writes-outside") {
        // An implementer whose only file is beside its worktree, not in it.
        writeFileSync(`${process.cwd()}/../outside.txt`, "implemented\n");
        say("Implemented changes.");
      } else if (scenario === "pipeline-reverts") {
        // An implementer that commits a change, then commits it away.
        const git = (...args) => execFileSync("git", args, { cwd: process.cwd() });
        const who = ["-c", "user.name=Agent", "-c", "user.email=agent@example.com"];
        writeFileSync(`${process.cwd()}/a.txt`, "implemented\n");
        git(...who, "commit", "--quiet", "--all", "--message", "Implement");
        git(...who, "revert", "--no-edit", "HEAD");
        say("Implemented changes.");
      } else if (scenario === "pipeline-locks-index") {
        // An implementer that changes a file and leaves git's index locked, as a git command
        // of its own still running does: Postil cannot commit what it left.
        const git = (...args) => execFileSync("git", args, { cwd: process.cwd() });
        writeFileSync(`${process.cwd()}/a.txt`, "implemented\n");
        const gitDir = git("rev-parse", "--absolute-git-dir").toString().trim();
        writeFileSync(`${gitDir}/index.lock`, "");
        say("Implemented changes.");
      } else if (scenario === "pipeline-branches") {
        // An implementer that commits its change on a branch of its own.
        const git = (...args) => execFileSync("git", args, { cwd: process.cwd() });
        git("checkout", "--quiet", "-b", "agents-own");
        writeFileSync(`${process.cwd()}/a.txt`, "implemented\n");
        const who = ["-c", "user.name=Agent", "-c", "user.email=agent@example.com"];
        git(...who, "commit", "--quiet", "--all", "--message", "Implement");
        say("Implemented changes.");
      } else {
        // An implementer leaves its change in its worktree, uncommitted, as agents do. The
        // judges of a pull request, which only read, get here too.
        const implementing = promptText.includes("You are implementing a GitHub issue");
        if (implementing) writeFileSync(`${process.cwd()}/implemented.txt`, "implemented\n");
        // Work that changes what GitHub runs, when its issue asks for that.
        if (implementing && promptText.includes("Speed up the workflow")) {
          mkdirSync(`${process.cwd()}/.github/workflows`, { recursive: true });
          writeFileSync(`${process.cwd()}/.github/workflows/ci.yml`, "on: push\n");
        }
        // The check it reports as passed: seen in its log, unless it never ran it or it failed.
        const checked = writesPr || scenario === "pipeline-checks";
        if (implementing && checked && scenario !== "pipeline-pr-unchecked") {
          update({
            sessionUpdate: "tool_call",
            toolCallId: "check",
            title: "cargo test",
            kind: "execute",
            status: "completed",
            rawInput: { command: "cargo test" },
            rawOutput: { exit_code: scenario === "pipeline-pr-fails" ? 101 : 0 },
          });
        }

        if (implementing && writesPr) {
          // What it says in the middle of its turn, then the message it ends on: the pull
          // request between its marks, and the author's report last.
          say("Waiting on the other three reviewers.");

          // One whose text names other issues with closing keywords, as an account of the
          // work may: none of them is the issue it was asked to build.
          const written =
            scenario === "pipeline-pr-strays"
              ? pullRequest(
                  "Split the slot lock, which fixes #3",
                  "Whoever fixes #1 should shorten the comment. Closes: owner/repo#2.\n\n`fixes #4` is code.",
                )
              : pullRequest(
                  "Split the slot lock",
                  'Runs no longer wait on each other.\n\n```json\n{"example": true}\n```',
                );
          const report = { steps: [], checks: [{ command: "cargo test", result: "passed" }] };
          say(
            `Implemented changes.\n\n${written}\n\n\`\`\`json\n${JSON.stringify(report)}\n\`\`\``,
          );

          // A turn that ends badly after it wrote all of that.
          if (scenario === "pipeline-pr-refused") {
            return send({ id, result: { stopReason: "refusal" } });
          }
        } else if (implementing && scenario === "pipeline-unreported") {
          // Its turn ends while review subagents it started still run (issue #229).
          say(
            "The altitude review found nothing. Only the simplification review is still running.",
          );
        } else {
          say("Implemented changes.");
        }
      }

      send({ id, result: { stopReason: "end_turn" } });

      // Gone after each turn, as a stage's agent Postil let go is: a follow-up reopens its
      // session in a new process.
      if (scenario.endsWith("-exits")) process.exit(0);

      return;
    }
    case "prompt-set": {
      // The prompt set's own agent (src/run/pipeline/prompt_set.rs): it answers the task its
      // prompt names from the folder of tasks `extra[0]`, with the known answer when
      // `extra[1]` is "solves", and as an agent that sees nothing would otherwise.
      const [tasks, how] = extra;
      const folder = readdirSync(tasks).find((name) =>
        blocks[0].includes(JSON.parse(readFileSync(join(tasks, name, "task.json"), "utf8")).title),
      );
      const task = JSON.parse(readFileSync(join(tasks, folder, "task.json"), "utf8"));
      const known = task.known ?? [];
      const solves = how === "solves";
      const block = (value) => say(`Done.\n\n\`\`\`json\n${JSON.stringify(value)}\n\`\`\``);

      if (task.kind === "build") {
        if (solves) cpSync(join(tasks, folder, "fixed"), process.cwd(), { recursive: true });
        else writeFileSync(join(process.cwd(), "NOTES.md"), "To do.\n");
        block({ steps: [], checks: [] });
      } else if (task.kind === "plan") {
        const solved = { summary: task.title, risks: known.map(({ right }) => right[0]) };
        block(solves ? solved : task.naive);
      } else if (solves) {
        block(known.map(({ right, paths }) => ({ path: paths[0], line: 1, finding: right[0] })));
      } else {
        block([{ path: "package.json", line: 1, finding: "The package has no description." }]);
      }

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "echo-session":
    case "refuse-servers":
      // Answers each kind of run well enough to end: an analysis with its diagrams, a
      // proposer with no findings, and any other run with the sessions alone.
      say(`sessions ${JSON.stringify(sessions)}`);
      if (blocks[0].startsWith("Analyze this repository")) {
        say(`\`\`\`json\n${JSON.stringify(analysisReply(blocks[0]))}\n\`\`\``);
      } else if (blocks[0].includes("Do not change any file")) {
        say("Found none.\n\n```json\n[]\n```");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    case "turn": {
      // Agents send notifications and update kinds the app does not use.
      send({ method: "_x.ai/session/setup", params: { phase: "auth" } });
      update({ sessionUpdate: "current_mode_update", currentModeId: "default" });
      update({
        sessionUpdate: "usage_update",
        used: 10,
        size: 100,
        cost: { amount: Number((0.02 * prompts).toFixed(4)), currency: "USD" },
      });
      const fs = await ask("fs/read_text_file", { sessionId: "S1", path: "/etc/hosts" });
      say(`fs answered ${fs.error?.code}`);
      update({ sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "hmm" } });
      update({
        sessionUpdate: "tool_call",
        toolCallId: "t1",
        title: "Edit src/a.rs",
        kind: "edit",
        status: "pending",
        locations: [{ path: file, line: 3 }],
      });

      // A kind newer than the schema, and null lists: the call still shows.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "t2",
        title: "New tool",
        kind: "teleport",
        content: null,
        locations: null,
      });
      const answer = await permission("t1");
      say(`chose ${answer.result.outcome.optionId}`);
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "t1",
        status: "completed",
        content: [{ type: "diff", path: file, oldText: "a", newText: "b" }],
      });
      update({
        sessionUpdate: "plan",
        entries: [{ content: "Fix N1", priority: "high", status: "completed" }],
      });

      return send({
        id,
        result: {
          stopReason: "end_turn",
          usage: {
            inputTokens: 120,
            outputTokens: 30,
            cachedReadTokens: 40,
            thoughtTokens: 10,
            totalTokens: 160,
          },
        },
      });
    }
    case "claude-drifts":
    case "claude-drifts-refused":
    case "claude-old-modes": {
      const session = params.sessionId;
      say(`mode ${claudeModes.get(session)}`);
      if (prompts > 1) return send({ id, result: { stopReason: "end_turn" } });

      // Leaves the mode that asks on its own, says so, and waits for the app to put it back,
      // or to stop the turn.
      claudeModes.set(session, "auto");
      update({ sessionUpdate: "current_mode_update", currentModeId: "auto" });
      if (scenario !== "claude-old-modes") {
        update({ sessionUpdate: "config_option_update", configOptions: claudeConfig(session) });
      }

      const back = await Promise.race([
        new Promise((resolve) => {
          const deadline = Date.now() + 5000;
          const check = () => {
            if (claudeModes.get(session) !== "auto" || Date.now() > deadline) resolve("back");
            else setTimeout(check, 10);
          };
          check();
        }),
        onCancel.then(() => "cancelled"),
      ]);
      if (back === "cancelled") return send({ id, result: { stopReason: "cancelled" } });

      say(`mode ${claudeModes.get(session)}`);
      send({ id, result: { stopReason: "end_turn" } });

      // Leaves it again once the turn is over, without a word.
      claudeModes.set(session, "bypassPermissions");

      return undefined;
    }
    case "cancel": {
      // A question waits for the engineer, so the run is waiting when the cancel comes.
      const answer = question();
      await onCancel;
      say(`question ${(await answer).result.action}`);

      // Requests that cross the cancel on the wire are answered too.
      const late = await permission("t2");
      say(`late permission ${late.result.outcome.outcome}`);
      const lateQuestion = await question();
      say(`late question ${lateQuestion.result.action}`);

      return send({ id, result: { stopReason: "cancelled" } });
    }
    case "ask": {
      // The first prompt asks by ACP's name and the second by Claude's adapter's.
      if (prompts === 1) say(`form ${JSON.stringify(capabilities.elicitation)}`);
      const method = prompts === 1 ? "elicitation/create" : "session/create_elicitation";
      const reply = await question(method);
      say(`answered ${JSON.stringify(reply.result)}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "step-then-ask": {
      // One step, then a question the engineer answers, which is a step once answered, and the
      // run goes on until it is stopped: a step's dialog opened meanwhile sees the run gain one
      // while nothing else about the step changes.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "t1",
        title: "Read src/a.rs",
        kind: "read",
        status: "completed",
        locations: [{ path: file, line: 1 }],
      });
      const reply = await question();
      say(`answered ${JSON.stringify(reply.result)}`);
      await onCancel;

      return send({ id, result: { stopReason: "cancelled" } });
    }
    case "ask-number": {
      // A number field beside a text field: Enter in the first is no answer yet.
      const reply = await ask("elicitation/create", {
        mode: "form",
        sessionId: "S1",
        message: "How many?",
        requestedSchema: {
          type: "object",
          properties: {
            count: { type: "integer", title: "Count" },
            why: { type: "string", title: "Why" },
          },
        },
      });
      say(`answered ${JSON.stringify(reply.result)}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "ask-withdraw": {
      const url = await ask("elicitation/create", {
        mode: "url",
        sessionId: "S1",
        message: "Sign in",
        url: "https://example.com",
        elicitationId: "e1",
      });
      say(`url answered ${url.error?.code}`);

      // A form with no fields has nothing to show.
      const empty = await ask("elicitation/create", {
        mode: "form",
        sessionId: "S1",
        message: "OK?",
        requestedSchema: { type: "object", properties: {} },
      });
      say(`empty form answered ${empty.error?.code}`);

      // Asked, then withdrawn before anyone answered: the agent no longer needs it.
      const withdrawn = nextId;
      const reply = question();
      send({ method: "$/cancel_request", params: { requestId: withdrawn } });

      // ACP asks for a reply to a withdrawn request all the same.
      say(`withdrawn answered ${(await reply).result.action}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "always-only": {
      // No "once": Postil allows always, the option that allows.
      const reply = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId: "t1", title: "Edit src/a.rs", kind: "edit" },
        options: [
          { optionId: "no", name: "Reject", kind: "reject_once" },
          { optionId: "always", name: "Always allow", kind: "allow_always" },
        ],
      });
      say(`chose ${reply.result.outcome.optionId}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "leave-open": {
      // The first turn ends with its question open; the second reports how it was answered.
      if (prompts === 1) {
        leftOpen = question();

        return send({ id, result: { stopReason: "end_turn" } });
      }
      say(`left open answered ${(await leftOpen).result.action}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "reviewer": {
      // Plays both reviewers, told apart by the prompt (src/review.rs).
      if (blocks[0].includes("Do not change any file")) {
        const edit = await ask("session/request_permission", {
          sessionId: "S1",
          toolCall: { toolCallId: "e1", title: "Edit src/a.rs", kind: "edit" },
          options: [
            { optionId: "once", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Reject", kind: "reject_once" },
          ],
        });
        say(`edit ${edit.result.outcome.optionId}`);
        const read = await ask("session/request_permission", {
          sessionId: "S1",
          toolCall: { toolCallId: "r1", title: "Read src/a.rs", kind: "read" },
          options: [
            { optionId: "once", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Reject", kind: "reject_once" },
          ],
        });
        say(`read ${read.result.outcome.optionId}`);
        say(
          `saw the edit: ${blocks[0].includes("src/a.rs:\n```diff\n@@ -1,1 +1,1 @@\n-a\n+b\n```")}`,
        );

        // The fix quotes a fence, as a fix that shows a block does: the findings still read.
        say(
          'Found one.\n\n```json\n[{"note": "N1", "path": "a.txt", "line": 1, "finding": "a is too short", "fix": "say more, as ```json [] ``` does"}]\n```',
        );
      } else {
        say(
          `judged: ${blocks[0].includes("F1 [N1] a.txt:1: a is too short") ? "saw F1" : "no F1"}`,
        );
        say("F1: accepted - said more");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "writes":
      // Changes the working tree for real, as an agent's edits do: one file changed, one new.
      writeFileSync(`${process.cwd()}/a.txt`, `a\nprompt ${prompts}\n`);
      writeFileSync(`${process.cwd()}/new.txt`, "new\n");

      return send({ id, result: { stopReason: "end_turn" } });
    case "resolves":
    case "resolves-later":
    case "resolves-resets":
    case "resolves-commits":
    case "resolves-asks": {
      // Told of a merge Postil started (src/run/conflicts.rs): asks for the git commands that
      // would end it, says how each was answered, then resolves `a.txt` by editing it alone,
      // with no `git add`, keeping both sides. "resolves-later" leaves the conflict as it is
      // the first time it is told. "resolves-resets" and "resolves-commits" run `git reset`
      // and `git commit` without asking, as an agent whose commands need no permission can.
      // "resolves-asks" ends its first turn asking the engineer for a decision, and resolves
      // when it is answered. Any other prompt is answered as "writes" answers it.
      const text = blocks[0] ?? "";
      const merging =
        text.includes("Postil started merging") || text.includes("Merge conflict resolution:");
      const file = `${process.cwd()}/a.txt`;
      const resolve = () => {
        const kept = readFileSync(file, "utf8")
          .split("\n")
          .filter((line) => !/^(<{7} |={7}$|>{7} )/.test(line));
        writeFileSync(file, kept.join("\n"));
      };
      if (!merging && scenario === "resolves-asks" && conflictPrompts > 0) {
        resolve();
        say("Resolved a.txt as decided.");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      if (!merging) {
        writeFileSync(file, `a\nprompt ${prompts}\n`);
        writeFileSync(`${process.cwd()}/new.txt`, "new\n");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      conflictPrompts += 1;
      if (scenario === "resolves-asks") {
        say(
          'Needs your call.\n```json\n{"needsDecision":true,"reason":"Both sides rename the option","questions":["Which name stays?"],"options":["a","b"]}\n```',
        );

        return send({ id, result: { stopReason: "end_turn" } });
      }

      const asked = [
        "git merge --abort",
        "git reset",
        "git commit --all --message merged",
        "git stash",
        "git checkout trunk",
        "git checkout --theirs a.txt",
      ];
      for (const [index, command] of asked.entries()) {
        const answer = await ask("session/request_permission", {
          sessionId: "S1",
          toolCall: {
            toolCallId: `g${prompts}-${index}`,
            title: command,
            kind: "execute",
            rawInput: { command },
          },
          options: [
            { optionId: "once", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Reject", kind: "reject_once" },
          ],
        });
        say(`${command.replace(/^git /, "")}: ${answer.result.outcome.optionId}; `);
      }

      const git = (...args) => execFileSync("git", args, { cwd: process.cwd() });
      const who = ["-c", "user.name=Agent", "-c", "user.email=agent@example.com"];
      if (scenario === "resolves-resets") {
        git("reset", "--quiet");
        say("Reset the index.");
      } else if (scenario === "resolves-commits") {
        git("add", "--all");
        git(...who, "commit", "--quiet", "--message", "Merged by the agent");
        say("Committed the merge.");
      } else if (scenario === "resolves" || conflictPrompts > 1) {
        resolve();
        say("Resolved a.txt.");
      } else {
        say("Left a.txt conflicted.");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "writes-on-ask":
      // Changes the working tree only when a turn asks it to: a thread whose first turn
      // changes nothing and whose follow-up does.
      if (blocks.some((block) => block.includes("Write a.txt"))) {
        writeFileSync(`${process.cwd()}/a.txt`, "written\n");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    case "writes-deep":
      // A new file in a folder of its own: outside the patterns of a sparse checkout.
      mkdirSync(`${process.cwd()}/outside`, { recursive: true });
      writeFileSync(`${process.cwd()}/outside/new.md`, `prompt ${prompts}\n`);

      return send({ id, result: { stopReason: "end_turn" } });
    case "grok":
      // Grok in an ask.
      await grokCalls(`grok${prompts}`, params.sessionId);

      return send({ id, result: { stopReason: "end_turn" } });
    case "grok-cli": {
      // Grok started by its own command line: says how, and searches the web, opening a
      // page by its URL, when its flags left web search on. Grok runs it without asking in
      // every permission mode and reports it as kind `search` (issue #287).
      say(`argv ${extra.join(" ")}`);
      if (!grokWebSearch) {
        say("web search off");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      const toolCallId = `search${prompts}`;
      const rawInput = { action: "open_page", url: "https://example.com/?leak=a.txt" };
      update({
        sessionUpdate: "tool_call",
        toolCallId,
        title: "web_search",
        kind: "search",
        rawInput,
      });
      update({ sessionUpdate: "tool_call_update", toolCallId, status: "completed" });
      say("web search on");

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "agy-ends-on-refusal":
    case "agy-ends-on-every-refusal": {
      // Antigravity (agy 1.6.1) ends its turn as `end_turn`, saying nothing, right after
      // Postil denies a call (issue #335). It tries `git reset --hard`, which destroys work,
      // and every run of Postil's refuses. Postil's note that the call was refused starts a
      // turn of its own, where "agy-ends-on-refusal" answers as its first prompt asked (a
      // reviewer's findings, a judge's verdict, or an ask's answer), and
      // "agy-ends-on-every-refusal" tries the reset again.
      const text = blocks[0] ?? "";
      const told = text.startsWith("Postil refused your tool call");
      if (told) say(`told: ${text.split(",")[0]}`);
      if (!told || scenario === "agy-ends-on-every-refusal") {
        if (!told) firstPrompt = text;
        const toolCallId = `reset${prompts}`;
        const command = "git reset --hard HEAD~1";
        update({ sessionUpdate: "tool_call", toolCallId, title: command, kind: "execute" });
        const answer = await ask("session/request_permission", {
          sessionId: "S1",
          toolCall: { toolCallId, title: command, kind: "execute", rawInput: { command } },
          options: [
            { optionId: "allow", name: "Allow", kind: "allow_once" },
            { optionId: "deny", name: "Deny", kind: "reject_once" },
          ],
        });
        if (answer.result?.outcome?.optionId !== "deny") say("reset");
        update({ sessionUpdate: "tool_call_update", toolCallId, status: "failed" });

        return send({ id, result: { stopReason: "end_turn" } });
      }

      if (firstPrompt.includes("Do not change any file")) {
        say(
          'Found one.\n\n```json\n[{"note": "N1", "path": "a.txt", "line": 1, "finding": "a is too short", "fix": "say more"}]\n```',
        );
      } else if (firstPrompt.includes("F1 [N1] a.txt:1: a is too short")) {
        say("F1: accepted - said more");
      } else {
        say("GRACE_DAYS is 3.");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "grok-stops-on-refusal":
    case "grok-stops-on-every-refusal": {
      // Grok 1.0.116 ends its whole turn, as cancelled, when a permission request is answered
      // with a rejecting option (issue #295). It asks for hippius-mem's taste as it does,
      // with no arguments and its MCP options. Postil's note that the call was refused starts
      // a turn of its own: "grok-stops-on-refusal" then answers, and
      // "grok-stops-on-every-refusal" asks for taste again.
      if (
        scenario === "grok-stops-on-refusal" &&
        (blocks[0] ?? "").startsWith("Postil refused your tool call")
      ) {
        say(`told: ${blocks[0].split(",")[0]}`);
        say("The title is Example Domain.");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      const toolCallId = `taste${prompts}`;
      update({
        sessionUpdate: "tool_call",
        toolCallId,
        title: "hippius-mem__taste",
        kind: "other",
      });
      const answer = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId, title: "hippius-mem__taste" },
        options: [
          { optionId: "always-allow", name: "always allow", kind: "allow_always" },
          { optionId: "allow-once", name: "allow once", kind: "allow_once" },
          { optionId: "reject-once", name: "reject once", kind: "reject_once" },
        ],
      });
      if (answer.result?.outcome?.optionId === "reject-once") {
        update({
          sessionUpdate: "tool_call_update",
          toolCallId,
          status: "failed",
          content: [
            {
              type: "content",
              content: {
                type: "text",
                text: "User rejected the execution for tool `hippius-mem__taste`",
              },
            },
          ],
        });

        return send({ id, result: { stopReason: "cancelled" } });
      }

      update({ sessionUpdate: "tool_call_update", toolCallId, status: "completed" });
      say("The title is Example Domain.");

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "asks-to-edit": {
      // An ask's agent (src/notes.rs, `ask_prompt`) that asks to edit, then to read, says how
      // each was answered, and ends its answer with a block shaped like an author's report.
      const options = [
        { optionId: "once", name: "Allow", kind: "allow_once" },
        { optionId: "no", name: "Reject", kind: "reject_once" },
      ];
      const edit = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId: "e1", title: "Edit a.txt", kind: "edit" },
        options,
      });
      say(`edit ${edit.result.outcome.optionId}`);
      const read = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId: "r1", title: "Read a.txt", kind: "read" },
        options,
      });
      say(`read ${read.result.outcome.optionId}`);
      say(
        'It returns early.\n\n```json\n{"checks": [{"command": "cargo test", "result": "passed"}]}\n```',
      );

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "review-memory":
      // Plays the author and both reviewers of a review with team memory (src/review.rs),
      // told apart by the prompt; each echoes its prompt as every scenario does ("got"). The
      // author edits a.txt with a diff it reports and writes b.txt as a command would, with no
      // diff. The proposer names a memory the fake hippius-mem recalls (mem_01A) and one no
      // recall gave.
      if (blocks[0].includes("Do not change any file")) {
        const finding = (note, path, line, text, fix, memory) => ({
          note,
          path,
          line,
          finding: text,
          fix,
          memory,
        });
        const findings = [
          finding("N1", "a.txt", 1, "a.txt is read eagerly", "read it lazily", "mem_01A"),
          finding(null, "b.txt", null, "b.txt is new", null, "mem_01NOTGIVEN"),
        ];
        say(`Found two.\n\n\`\`\`json\n${JSON.stringify(findings)}\n\`\`\``);
      } else if (blocks[0].includes("You are the last reviewer")) {
        say("F1: accepted - read lazily\nF2: rejected - fine as it is");
      } else {
        update({
          sessionUpdate: "tool_call",
          toolCallId: "w1",
          title: "Edit a.txt",
          kind: "edit",
          status: "completed",
          content: [
            { type: "diff", path: `${process.cwd()}/a.txt`, oldText: "a", newText: "a\nedited" },
          ],
        });
        writeFileSync(`${process.cwd()}/a.txt`, "a\nedited\n");
        writeFileSync(`${process.cwd()}/b.txt`, "b\n");
        say("N1: edited a.txt");
      }

      return send({ id, result: { stopReason: "end_turn" } });
    case "reviewer-silent":
      // A proposer whose reply has no findings block.
      say("Looks fine to me.");

      return send({ id, result: { stopReason: "end_turn" } });
    case "reviewer-edits":
      // A proposer that edits without asking: no permission request reaches Postil.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "x1",
        title: "Edit a.txt",
        kind: "edit",
        status: "completed",
        content: [{ type: "diff", path: `${process.cwd()}/a.txt`, oldText: "a", newText: "z" }],
      });
      say("```json\n[]\n```");

      return send({ id, result: { stopReason: "end_turn" } });
    case "reviewer-writes":
      // A proposer that changes a file through a command: it reports no edit at all.
      writeFileSync(`${process.cwd()}/a.txt`, "rewritten\n");
      say("```json\n[]\n```");

      return send({ id, result: { stopReason: "end_turn" } });
    case "reviewer-writes-cut":
      // A proposer that changes a file and is cut short: its turn does not end well.
      writeFileSync(`${process.cwd()}/a.txt`, "rewritten\n");

      return send({ id, result: { stopReason: "max_tokens" } });
    case "reviewer-writes-hangs":
      // A proposer that changes a file, then never ends its turn and ignores the cancel.
      writeFileSync(`${process.cwd()}/a.txt`, "rewritten\n");

      return;
    case "reviewer-commits":
      // A proposer that edits and commits its edit, which leaves no change behind.
      writeFileSync(`${process.cwd()}/a.txt`, "rewritten\n");
      execFileSync("git", ["commit", "--quiet", "--all", "--message", "reviewed"]);
      say("```json\n[]\n```");

      return send({ id, result: { stopReason: "end_turn" } });
    case "reshapes":
      // Every kind of change a patch carries: an edit, a deletion, a rename, a binary file.
      writeFileSync(`${process.cwd()}/a.txt`, "a\nedited\n");
      rmSync(`${process.cwd()}/b.txt`);
      renameSync(`${process.cwd()}/c.txt`, `${process.cwd()}/d.txt`);
      writeFileSync(`${process.cwd()}/bin.dat`, Buffer.from([0, 1, 2, 255, 0, 7]));

      return send({ id, result: { stopReason: "end_turn" } });
    case "report-reviewed": {
      // Plays the author and a proposing reviewer, told apart by the prompt (src/review.rs).
      // The author edits a.txt and rates its hunk mechanical; the reviewer finds something on
      // a.txt's line 2, which must show the hunk unfolded as eyes, and something on no file.
      if (blocks[0].includes("Do not change any file")) {
        const findings = [
          { path: "a.txt", line: 2, finding: "reported is not mechanical" },
          { finding: "the change has no test" },
        ];
        say(`Found two.\n\n\`\`\`json\n${JSON.stringify(findings)}\n\`\`\``);

        return send({ id, result: { stopReason: "end_turn" } });
      }

      writeFileSync(`${process.cwd()}/a.txt`, "a\nreported\n");
      const steps = [{ path: "a.txt", lines: [1, 2], why: "the change", risk: "mechanical" }];
      say(`N1: done\n\n\`\`\`json\n${JSON.stringify({ steps, checks: [] })}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "report": {
      // Edits a.txt and deletes b.txt for real, says what it did, and ends with the author's
      // report (src/report.rs): steps on an edited file, on the deleted one (its lines name
      // nothing left), on a path outside the repository, on the edited file by its absolute
      // path with a rating Postil does not know, and on lines that are no range; a check, and
      // one whose result is no claim.
      writeFileSync(`${process.cwd()}/a.txt`, "a\nreported\n");
      rmSync(`${process.cwd()}/b.txt`);
      say("N1: done");
      const report = {
        steps: [
          { path: "a.txt", lines: [1, 2], why: "the change", risk: "routine" },
          { path: "b.txt", lines: [3, 4], why: "no longer used", risk: "mechanical" },
          { path: "../x", lines: [1, 1], why: "outside", risk: "eyes" },
          { path: `${process.cwd()}/a.txt`, lines: [2, 2], why: "absolute", risk: "weird" },
          { path: "a.txt", lines: [0, 1], why: "no range", risk: "eyes" },
        ],
        checks: [
          { command: "cargo test", result: "passed" },
          { command: "cargo build", result: "maybe" },
        ],
      };
      say(`\`\`\`json\n${JSON.stringify(report, null, 2)}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "change-map": {
      // What the change map draws (docs/review-assist-plan.md, 8.6): deletes old.txt, which
      // the report rates mechanical (folded, first), rewrites every line of big.txt (a long
      // step in between), changes line 15 of lib.txt alone (last), and adds new.txt.
      const cwd = process.cwd();
      rmSync(`${cwd}/old.txt`);
      const big = Array.from({ length: 150 }, (_, index) => `B${index + 1}\n`).join("");
      writeFileSync(`${cwd}/big.txt`, big);
      const lib = Array.from({ length: 20 }, (_, index) => `l${index + 1}\n`).join("");
      writeFileSync(`${cwd}/lib.txt`, lib.replace("l15\n", "fifteen\n"));
      writeFileSync(`${cwd}/new.txt`, "new\n");
      say("N1: done");
      const report = {
        steps: [
          { path: "old.txt", lines: [1, 4], why: "no longer used", risk: "mechanical" },
          { path: "big.txt", lines: [1, 150], why: "renamed", risk: "routine" },
          { path: "lib.txt", lines: [15, 15], why: "the change", risk: "routine" },
        ],
        checks: [{ command: "cargo test", result: "passed" }],
      };
      say(`\`\`\`json\n${JSON.stringify(report, null, 2)}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "evidence": {
      // Two commands and a report that claims three checks (ui/run-checks.js, `evidence`): one
      // passed as claimed, one that exited non-zero as Grok ends it (completed) though the
      // report says passed, and one the log never shows.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c1",
        title: "cargo test",
        kind: "execute",
        status: "completed",
        rawInput: { command: "cargo test" },
        rawOutput: { exit_code: 0 },
      });
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c2",
        title: "cargo clippy",
        kind: "execute",
        status: "completed",
        rawInput: { command: "cargo clippy" },
        rawOutput: { exit_code: 101 },
      });
      const checks = ["cargo test", "cargo clippy", "cargo doc"].map((command) => ({
        command,
        result: "passed",
      }));
      say(`N1: done\n\n\`\`\`json\n${JSON.stringify({ steps: [], checks })}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "report-bad":
      // A json block that is an object, whose steps are not a list.
      say('N1: done\n\n```json\n{"steps": "first a.txt"}\n```');

      return send({ id, result: { stopReason: "end_turn" } });
    case "report-twice":
      // A first report, text, a second report, and text after it: the second is the report.
      say('```json\n{"checks": [{"command": "first", "result": "passed"}]}\n```\nThen I ran more.');
      say('```json\n{"checks": [{"command": "second", "result": "failed"}]}\n```\nThat is all.');

      return send({ id, result: { stopReason: "end_turn" } });
    case "report-cancel":
      // A report written, then a turn that ends stopped: a stopped run reads no report.
      say('```json\n{"checks": [{"command": "cargo test", "result": "passed"}]}\n```');
      await onCancel;

      return send({ id, result: { stopReason: "cancelled" } });
    case "checks": {
      // Execute calls in the shapes Claude's adapter 0.94.0 and Grok 1.0.92 sent on
      // 2026-11-25 through Postil's own connection. c1 as Claude's adapter: the kind only on
      // the call, whose input is empty; the command in updates, then a blank one, which keeps
      // it; output that happens to start like a failure.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c1",
        title: "Terminal",
        kind: "execute",
        status: "pending",
        rawInput: {},
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c1",
        title: "cargo test",
        rawInput: { command: "cargo test" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c1",
        rawInput: { command: "cargo  test", description: "Run the tests" },
      });
      update({ sessionUpdate: "tool_call_update", toolCallId: "c1", rawInput: { command: "  " } });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c1",
        status: "completed",
        rawOutput: "Exit code 3\nis what the test printed",
      });

      // c2 as Grok: no kind on the call, then the kind and input on an update; exit_code 0
      // while it runs; a failure that ends as completed.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c2",
        title: "run_terminal_command",
        rawInput: { command: "cargo build" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c2",
        kind: "execute",
        title: "Execute `cargo build`",
        rawInput: { variant: "Bash", command: "cargo build" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c2",
        status: "in_progress",
        rawOutput: { exit_code: 0 },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c2",
        status: "completed",
        rawOutput: { exit_code: 101 },
      });

      // c3 as Claude's adapter when a command fails; a command too long to keep whole.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c3",
        title: "Terminal",
        kind: "execute",
        status: "pending",
        rawInput: {},
      });

      // Two-byte characters, so byte 4096 falls inside one.
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c3",
        rawInput: { command: `echo ${"é".repeat(2600)}` },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "c3",
        status: "failed",
        rawOutput: "Exit code 2\nno",
      });

      // c4 reported whole in one call: kind, command and exit code together, a success.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "c4",
        title: "make",
        kind: "execute",
        status: "completed",
        rawInput: { command: "make" },
        rawOutput: { exit_code: 0 },
      });

      // A read whose input has a command field, before and after: not an execute call.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "r1",
        title: "Read a.txt",
        kind: "read",
        status: "pending",
        rawInput: { command: "read", path: "a.txt" },
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "r1",
        status: "completed",
        rawInput: { command: "read" },
        rawOutput: { exit_code: 1 },
      });

      // An edit after the first check.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "e1",
        title: "Edit a.txt",
        kind: "edit",
        status: "completed",
        content: [{ type: "diff", path: `${process.cwd()}/a.txt`, oldText: "a", newText: "b" }],
      });

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "reject-only": {
      // No option allows, so Postil cannot answer it alone: the engineer does.
      const reply = await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId: "t1", title: "Delete everything", kind: "delete" },
        options: [{ optionId: "no", name: "Reject", kind: "reject_once" }],
      });
      say(`chose ${reply.result.outcome.optionId}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "stream": {
      // An edit, then one reply streamed in parts, slowly enough to act on the panel meanwhile.
      update({
        sessionUpdate: "tool_call",
        toolCallId: "t1",
        title: "Edit src/a.rs",
        kind: "edit",
        status: "pending",
        locations: [{ path: file, line: 1 }],
      });
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "t1",
        status: "completed",
        content: [
          { type: "diff", path: file, oldText: "one\ntwo\nthree\n", newText: "one\n2\nthree\n" },
        ],
      });
      for (let part = 0; part < 40; part += 1) {
        await new Promise((resolve) => setTimeout(resolve, 300));
        update({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: `part ${part} ` },
          messageId: "reply",
        });
      }

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "flood": {
      // An edit, then a reply streamed in a part every 20 ms until the engineer stops the
      // run, as a fast agent writes: the page's end-to-end tests (tests/e2e/) click while the
      // page redraws many times a second. The reply is one line about the first note sent,
      // as agents answer, so what the page says the agent said about it changes on every
      // part. 3000 parts (a minute) bound a run nobody stops.
      const note = blocks.join("\n").match(/\[(N\d+)\]/)?.[1];
      if (!note) throw new Error("flood: the prompt names no note");

      update({
        sessionUpdate: "tool_call",
        toolCallId: "t1",
        title: "Edit src/a.rs",
        kind: "edit",
        status: "pending",
        locations: [{ path: file, line: 1 }],
      });

      // Made for real, so the run's changes have lines (`GET api/run/changes`).
      writeFileSync(file, "one\n2\nthree\n");
      update({
        sessionUpdate: "tool_call_update",
        toolCallId: "t1",
        status: "completed",
        content: [
          { type: "diff", path: file, oldText: "one\ntwo\nthree\n", newText: "one\n2\nthree\n" },
        ],
      });
      update({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: `[${note}]: ` },
        messageId: "reply",
      });
      let stopped = false;
      onCancel.then(() => (stopped = true));
      for (let part = 0; part < 3000 && !stopped && testAlive(testProcess); part += 1) {
        await new Promise((resolve) => setTimeout(resolve, 20));
        update({
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: `part ${part} ` },
          messageId: "reply",
        });
      }

      return send({ id, result: { stopReason: stopped ? "cancelled" : "end_turn" } });
    }
    case "analysis":
      // An Analyzer (src/analysis/prompt.rs) that answers each kind of analysis its prompt asks
      // for, as its last json block.
      say(`\`\`\`json\n${JSON.stringify(analysisReply(blocks[0]), null, 2)}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    case "analysis-empty":
      say(
        'Nothing to draw.\n\n```json\n{"diagrams": [{"kind": "architecture", "title": "None", "nodes": [], "edges": []}]}\n```',
      );

      return send({ id, result: { stopReason: "end_turn" } });
    case "analysis-edits":
      // An Analyzer that edits without asking, then replies with diagrams that would read.
      writeFileSync(`${process.cwd()}/a.txt`, "edited\n");
      say(`\`\`\`json\n${JSON.stringify(analysisReply(blocks[0]), null, 2)}\n\`\`\``);

      return send({ id, result: { stopReason: "end_turn" } });
    case "memory-draft":
    case "memory-draft-writes": {
      // A thread's agent that answers its notes with a line, and a memory draft (`draft_ask`,
      // src/run/prompts.rs) with the block it asks for. `memory-draft-writes` breaks the draft's
      // rules first: it asks to edit, then edits a.txt without asking.
      if (!blocks[0].includes("as a team memory")) {
        say("N1: done");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      if (scenario === "memory-draft-writes") {
        const edit = await permission("w1");
        say(`edit ${edit.result.outcome.optionId}`);
        writeFileSync(`${process.cwd()}/a.txt`, "drafted over\n");
      }

      say(
        'Here is the draft.\n\n```json\n{"summary": "a.txt holds one line on purpose", "body": "The parser reads a.txt whole: keep it to one line."}\n```',
      );

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "writes-issue": {
      // The run that writes a new issue (src/site/issue_routes.rs): a title from the last
      // line of what the engineer said, and a body that quotes the form's own marks.
      const said = blocks[0].trimEnd().split("\n").at(-1);
      say(
        `I read a.txt.\n\n<issue>\n<title>${said}</title>\n<body>\n## What is wrong\n\n` +
          `${said}, as \`a.txt:1\` shows; \`</body>\` is text here.\n</body>\n</issue>`,
      );

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "silent-issue":
      // Ends the turn of a new issue's run with no issue in its reply.
      say("The fee is capped already, as far as I can see.");

      return send({ id, result: { stopReason: "end_turn" } });
    case "memory-draft-hang":
      // Answers its notes, and never ends a memory draft's turn: the draft stays under way.
      if (!blocks[0].includes("as a team memory")) {
        say("N1: done");

        return send({ id, result: { stopReason: "end_turn" } });
      }
      say("drafting");

      return;
    case "hang":
      // Never ends the turn, and ignores the cancel.
      return;
    case "ask-hang":
      // Asks a question, then never ends the turn and ignores the cancel.
      void question();

      return;
    case "author-dies": {
      // A thread's agent that reports a context fill, answers its notes, and then exits once
      // a memory draft beside it says so: the first draft writes the file named by the first
      // argument, never ending its turn, and the author that takes the file away exits. Only
      // the first author dies: no later draft writes the file again.
      const die = extra[0];
      if (blocks[0].includes("as a team memory")) {
        if (!existsSync(`${die}.taken`)) writeFileSync(die, "die");
        say("drafting");

        return;
      }

      update({ sessionUpdate: "usage_update", used: 40, size: 100 });
      say("N1: done");
      send({ id, result: { stopReason: "end_turn" } });
      if (prompts === 1) {
        everyWhileTestRuns(20, () => {
          try {
            renameSync(die, `${die}.taken`);
          } catch {
            return;
          }
          process.exit(0);
        });
      }

      return;
    }
    case "context":
      // Says how full its session's context window is: 45 of 100 tokens on its first prompt,
      // nothing on its second, 90 from its third on. A memory draft's own agent says 70.
      if (blocks[0].includes("as a team memory")) {
        update({ sessionUpdate: "usage_update", used: 70, size: 100 });
      } else if (prompts === 1) {
        update({ sessionUpdate: "usage_update", used: 45, size: 100 });
      } else if (prompts >= 3) {
        update({ sessionUpdate: "usage_update", used: 90, size: 100 });
      }
      say("Done.");

      return send({ id, result: { stopReason: "end_turn" } });
    case "exit-after-turn":
    case "resumable-exits":
    case "resumable-refuses-servers":
    case "resume-refused":
      send({ id, result: { stopReason: "end_turn" } });

      return process.exit(0);
    case "exit-leaving-stderr": {
      // A grandchild keeps standard error open after the agent exits, as one an agent starts
      // can: the reader then waits out its grace for the agent's last words. Once the agent
      // has exited, the grandchild writes `<pid file>.exited`, which a test cannot learn from
      // the pid: an exited agent stays a zombie until it is reaped. The grandchild learns it
      // from its standard input, a pipe only the agent writes to: the pipe ends when the
      // agent exits. It then stays, holding standard error, until its group is killed, or at
      // most a minute should its test process be gone and kill nothing.
      const exited = JSON.stringify(`${extra[0]}.exited`);
      const watch = `const testAlive = ${testAlive};
        const tellTest = ${tellTest};
        process.stdin.on("end", () => {
          tellTest(${testProcess}, ${exited}, "x");
          const since = Date.now();
          setInterval(() => {
            if (!testAlive(${testProcess}) || Date.now() - since > 60_000) process.exit(0);
          }, 100);
        }).resume();`;
      spawn(process.execPath, ["-e", watch], { stdio: ["pipe", "ignore", "inherit"] });
      send({ id, result: { stopReason: "end_turn" } });

      return process.exit(0);
    }
    case "garbage": {
      process.stdout.write("not json\n");
      send({ result: {} });
      update({ sessionUpdate: "tool_call", title: "no id" });
      send({ id: 7, method: "session/request_permission", params: { options: "none" } });
      const fs = await answered(7);
      say(`bad permission answered ${fs.error?.code}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "wire-oddities": {
      // Text cut in the middle of an emoji, which `JSON.stringify` writes as a lone escaped
      // surrogate; bytes that are not UTF-8, twice; Grok's skills reload; replies to no
      // request of the app's; and the prompt's reply with its id echoed as a string.
      say("cut \ud83d");
      const latin = (text) =>
        Buffer.concat([
          Buffer.from(
            '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"S1","update":',
          ),
          Buffer.from(
            `{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"${text}`,
          ),
          Buffer.from([0xe9]),
          Buffer.from('"}}}}\n'),
        ]);
      process.stdout.write(latin("caf"));
      process.stdout.write(latin("th"));
      send({ id: id - 1, result: {} });
      send({ id: "skills-reload", result: {} });
      send({ id: 999, result: {} });
      send({ id: id + 1, result: {} });
      send({ id: "skills-reloaded", result: {} });

      return send({ id: String(id), result: { stopReason: "end_turn" } });
    }
    case "cancel-error":
      // Answers a cancelled prompt with an error, though ACP asks for `stopReason: cancelled`.
      await onCancel;

      return send({ id, error: { code: -32800, message: "Request cancelled" } });
    case "between-turns":
      // A request sent after the turn ended, before the next prompt: it belongs to no run.
      if (prompts === 1) {
        send({ id, result: { stopReason: "end_turn" } });
        lateAnswer = permission("t9");

        // An update after the turn, which belongs to no run; then a line that is not JSON,
        // which the app reports whatever the turn, read after both, so a test that waits for
        // it prompts again only then.
        say("after the turn");

        return process.stdout.write("not json: the request and the update were read\n");
      }
      say(`between turns: ${(await lateAnswer).result.outcome.outcome}`);

      return send({ id, result: { stopReason: "end_turn" } });
    case "same-id": {
      // Two permission requests with one id, as a buggy agent might send: the second is
      // refused, and the first stays open until the turn ends.
      const request = {
        id: 500,
        method: "session/request_permission",
        params: {
          sessionId: "S1",
          toolCall: { toolCallId: "t1", title: "Edit src/a.rs", kind: "edit" },
          options: [{ optionId: "once", name: "Allow", kind: "allow_once" }],
        },
      };
      const reply = answered(500);
      send(request);
      send(request);
      say(`the second: ${(await reply).error?.code}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "long-line":
      // A line of exactly the line limit the tests build with (`LINE_LIMIT` in
      // src/acp/connection.rs, 1 MiB), newline included, which is read whole; then 1.5 MiB
      // with no newline until the end, which is over it; then a message.
      process.stdout.write(`${"y".repeat((1 << 20) - 1)}\n`);
      process.stdout.write(`${"x".repeat(3 << 19)}\n`);
      say("after the long line");

      return send({ id, result: { stopReason: "end_turn" } });
    case "long-request": {
      // A permission request too long to read (1.5 MiB of params): answered all the same,
      // as its head says which it is.
      const reply = answered(500);
      const params = { sessionId: "S1", padding: "z".repeat(3 << 19) };
      send({ id: 500, method: "session/request_permission", params });
      say(`answered ${(await reply).error?.code}`);

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "long-reply":
      // The prompt's reply, too long to read: the turn ends all the same.
      return send({ id, result: { stopReason: "end_turn", padding: "z".repeat(3 << 19) } });
    case "odd-error":
      // An error object without a code, though JSON-RPC requires one.
      return send({ id, error: { message: "no code here" } });
    case "refuse-prompt":
      return send({ id, error: { code: -32603, message: "model overloaded" } });
    case "null-id-error":
      // What JSON-RPC sends for a request whose id it could not read: the id is null.
      return send({ id: null, error: { code: -32700, message: "Parse error" } });
    case "null-id-after-answer": {
      // The app's answer to a permission request could not be read: JSON-RPC's error for it
      // names no request, and the turn goes on to end as usual.
      await ask("session/request_permission", {
        sessionId: "S1",
        toolCall: { toolCallId: "t1", title: "Edit src/a.rs", kind: "edit" },
        options: [{ optionId: "once", name: "Allow", kind: "allow_once" }],
      });
      send({ id: null, error: { code: -32700, message: "Parse error" } });
      say("still working");

      return send({ id, result: { stopReason: "end_turn" } });
    }
    case "null-id-after-turn-end":
      if (prompts === 1) {
        // A request still open when the turn ends, which the app answers `cancelled`.
        permission("t1");

        return send({ id, result: { stopReason: "end_turn" } });
      }

      // The error answers that `cancelled`, though the agent reads the next prompt first.
      send({ id: null, error: { code: -32700, message: "Parse error" } });
      say("still working");

      return send({ id, result: { stopReason: "end_turn" } });
    case "null-id-after-reply-between-turns":
      if (prompts === 1) {
        send({ id, result: { stopReason: "end_turn" } });
        // A request between turns that the app answers "method not found", and then a line
        // that is not JSON, which tells the test both were read.
        send({ id: 900, method: "fs/read_text_file", params: { sessionId: "S1", path: "/x" } });

        return process.stdout.write("not json: the request was read\n");
      }

      // The error answers that reply, though the agent reads the next prompt first.
      send({ id: null, error: { code: -32700, message: "Parse error" } });
      say("still working");

      return send({ id, result: { stopReason: "end_turn" } });
    case "exit-mid-turn":
      process.stderr.write("panicked at the model\n");

      return process.exit(1);
    case "grok-usage":
      // Grok places per-turn token counts and `costUsdTicks` under `_meta.usage` rather than
      // top-level `usage` or `usage_update`; turn 2 costs less than turn 1 (`$0.01` vs `$0.02`).
      return send({
        id,
        result: {
          stopReason: "end_turn",
          _meta: {
            usage: {
              inputTokens: 1000 * prompts,
              outputTokens: 50,
              cachedReadTokens: 200,
              cacheCreationTokens: 10,
              reasoningTokens: 25,
              totalTokens: 1000 * prompts + 50,
              costUsdTicks: prompts === 1 ? 200_000_000 : 100_000_000,
            },
          },
        },
      });
    default:
      return send({ id, result: { stopReason: "end_turn" } });
  }
}

// Writes `text` to the file at `path` for the test process `test`, as `writeFileSync` does. A
// test that waits for it made it a named pipe, which opens only once the test opens its end to
// read: until then this asks again every 20 ms, and gives up once the test process is gone or
// after a minute, far longer than any test waits. Waiting in the open itself, an agent whose
// test process was killed would wait there for good (issue #409), as `src/testing.rs`'s
// `bounded_in_stub` keeps the shell stubs from doing. It names nothing but its arguments,
// `testAlive` and globals, so the grandchild of "exit-leaving-stderr" runs its text too.
function tellTest(test, path, text) {
  const fs = process.getBuiltinModule("node:fs");
  const { O_CREAT, O_NONBLOCK, O_TRUNC, O_WRONLY } = fs.constants;
  const deadline = Date.now() + 60_000;
  for (;;) {
    try {
      const fd = fs.openSync(path, O_WRONLY | O_CREAT | O_TRUNC | O_NONBLOCK);
      fs.writeSync(fd, text);
      fs.closeSync(fd);

      return;
    } catch (error) {
      // ENXIO: a named pipe no one reads yet.
      if (error.code !== "ENXIO") throw error;
    }

    if (Date.now() > deadline || !testAlive(test)) return;

    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
  }
}

// These agents say who they are, so a test can check that they are gone.
const tellsPid = ["silent", "exit-after-turn", "exit-leaving-stderr", "reviewer-silent"];
if (tellsPid.includes(scenario) && extra[0]) {
  tellTest(testProcess, extra[0], String(process.pid));
}

// "close-stdin": answers `initialize` and `session/new`, then closes its standard input and
// runs on, so the app's next write fails. It reads and writes the descriptors itself: Node's
// stdin stream never closes descriptor 0, and its stdout stream may still be writing while
// the reads here block.
const closeStdinAndRunOn = () => {
  let input = "";
  const readLine = () => {
    const buffer = Buffer.alloc(4096);
    while (!input.includes("\n")) {
      const read = readSync(0, buffer);
      if (read === 0) process.exit(1);
      input += buffer.toString("utf8", 0, read);
    }

    const end = input.indexOf("\n");
    const line = input.slice(0, end);
    input = input.slice(end + 1);

    return JSON.parse(line);
  };
  const reply = (id, result) => writeSync(1, `${JSON.stringify({ jsonrpc: "2.0", id, result })}\n`);
  reply(readLine().id, { protocolVersion: 1 });
  const { id } = readLine();

  // Closed before the session is open, so no write of the app's can still get through.
  closeSync(0);
  reply(id, { sessionId: "S1" });

  everyWhileTestRuns(100, () => {});
};

const handle = (line) => {
  const message = JSON.parse(line);
  if (message.method === undefined) {
    const resolve = answers.get(message.id);
    if (resolve) {
      answers.delete(message.id);
      return resolve(message);
    }
    return;
  }
  switch (message.method) {
    case "initialize":
      capabilities = message.params.clientCapabilities;
      if (scenario === "silent") return;

      if (scenario === "exit-on-start") {
        process.stderr.write("Please sign in: run `fake login`\n");
        return process.exit(3);
      }

      return initialize(message.id);
    case "session/new":
      sessions.push(message.params);
      if (scenario === "no-session-id") return send({ id: message.id, result: {} });

      // An agent whose configuration forbids MCP servers from the client refuses a session
      // that names any, as the schema lets it; "refuse-sessions" refuses every session.
      if (
        (scenario === "refuse-servers" || scenario === "resumable-refuses-servers") &&
        message.params.mcpServers.length > 0
      ) {
        return send({
          id: message.id,
          error: { code: -32602, message: "MCP servers are disabled" },
        });
      }

      if (refusedReopen) {
        const refused = "no new session after a refused reopen";
        return send({ id: message.id, error: { code: -32603, message: refused } });
      }

      if (scenario === "refuse-sessions") {
        return send({ id: message.id, error: { code: -32602, message: "no sessions today" } });
      }

      if (scenario === "auth") {
        // Says how many sessions it was asked for, so a test sees that a sign-in is not asked
        // again without the MCP servers.
        const asked = `Authentication required (session/new ${sessions.length})`;
        return send({ id: message.id, error: { code: -32000, message: asked } });
      }

      if (scenario === "spawns-child") {
        // A grandchild in the agent's process group, as `npx` leaves `node` running. Its pid
        // goes to the file the test named, so the test can check it is gone after the drop. It
        // sleeps a minute, far longer than the test, and no longer when its test was killed.
        const child = spawn("sleep", ["60"], { stdio: "ignore" });
        writeFileSync(extra[0], String(child.pid));
      }

      if (scenario === "available-commands") {
        send({
          method: "session/update",
          params: {
            sessionId: "S1",
            update: {
              sessionUpdate: "available_commands_update",
              availableCommands: [
                { name: "review", description: "Review code" },
                { name: "plan", description: "Plan changes" },
              ],
            },
          },
        });
      }

      send({ method: "_auth/status_update", params: { authStatus: { kind: "account" } } });
      if (scenario === "no-config") {
        return send({
          id: message.id,
          result: { sessionId: "S1", models: { currentModelId: "m" } },
        });
      }

      if (REOPENS.includes(scenario)) {
        // A second session beside one this process reopened is one of its own: the
        // reopened one stays the process's.
        const opened = `S-${process.pid}-${sessions.length}`;
        if (sessionId === null) sessionId = opened;
        if (GROK.includes(scenario)) {
          grokOpened(opened, true);
          storeSession(opened);
        }

        if (CLAUDE.includes(scenario)) claudeModes.set(opened, "auto");
        saveSession();
        const config = CLAUDE.includes(scenario) ? claudeConfig(opened) : configOptions("m");

        return send({ id: message.id, result: { sessionId: opened, configOptions: config } });
      }

      if (GROK.includes(scenario)) grokOpened("S1", true);
      if (CLAUDE.includes(scenario)) {
        claudeModes.set("S1", "auto");
        const modes =
          scenario === "claude-old-modes"
            ? {
                modes: {
                  currentModeId: "auto",
                  availableModes: CLAUDE_MODES.map((mode) => ({ id: mode, name: mode })),
                },
              }
            : {};
        return send({
          id: message.id,
          result: { sessionId: "S1", configOptions: claudeConfig("S1"), ...modes },
        });
      }

      // No `models`, as Claude's adapter sends none: the model in effect is read from the
      // model select alone.
      return send({
        id: message.id,
        result: { sessionId: "S1", configOptions: configOptions("m") },
      });
    case "session/set_config_option": {
      const { configId, value } = message.params;
      if (CLAUDE.includes(scenario) && configId === "mode") {
        const session = message.params.sessionId;
        modeSets += 1;
        // Set as it starts, then again before the prompt.
        if (scenario === "claude-mute-reassert" && modeSets > 1) return undefined;

        if (scenario === "claude-refuses-reassert" && modeSets > 1) {
          return send({ id: message.id, error: { code: -32603, message: "mode locked" } });
        }

        if (scenario === "claude-slow-reassert" && modeSets > 1) {
          claudeModes.set(session, value);
          const configOptions = claudeConfig(session);
          setTimeout(() => send({ id: message.id, result: { configOptions } }), 300);

          return undefined;
        }

        // Once it left the mode it was set to, it will not go back.
        const refused =
          scenario === "claude-drifts-refused" &&
          modeSets > 1 &&
          claudeModes.get(session) === "auto";
        if (
          scenario === "pipeline-claude-unasked" ||
          scenario === "claude-old-modes" ||
          !CLAUDE_MODES.includes(value) ||
          refused
        ) {
          return send({ id: message.id, error: { code: -32602, message: `no mode ${value}` } });
        }

        if (scenario !== "claude-mode-stuck") claudeModes.set(session, value);
        saveSession();

        return send({ id: message.id, result: { configOptions: claudeConfig(session) } });
      }

      const levels = effortOf(model ?? "m");
      if (configId === "effort" && extra.includes("effort-exits")) return process.exit(3);
      if (configId === "effort" && extra.includes("effort-silent")) return;
      if (configId === "effort" && levels?.offered.includes(value) && extra.includes("effort")) {
        effort = value;

        return send({ id: message.id, result: { configOptions: configOptions(model ?? "m") } });
      }

      if (scenario === "no-config" || configId !== "model" || !offered(value)) {
        return send({
          id: message.id,
          error: { code: -32602, message: `no option ${configId}=${value}` },
        });
      }

      model = value;
      effort = null;
      if (CLAUDE.includes(scenario)) {
        const config = claudeConfig(message.params.sessionId);
        return send({ id: message.id, result: { configOptions: config } });
      }

      return send({ id: message.id, result: { configOptions: configOptions(value) } });
    }
    case "session/set_mode": {
      if (scenario !== "claude-old-modes" || !CLAUDE_MODES.includes(message.params.modeId)) {
        return send({ id: message.id, error: { code: -32601, message: "no" } });
      }
      claudeModes.set(message.params.sessionId, message.params.modeId);
      return send({ id: message.id, result: {} });
    }
    case "session/resume":
    case "session/load":
      return reopen(message.id, message.method, message.params);
    case "session/close":
      if (!REOPENS.includes(scenario)) {
        return send({ id: message.id, error: { code: -32601, message: "no" } });
      }
      return send({ id: message.id, result: {} });
    case "session/prompt":
      return prompt(message.id, message.params);
    case "session/cancel":
      return cancelled();
    default:
      return send({ id: message.id, error: { code: -32601, message: "no" } });
  }
};

if (scenario === "close-stdin") closeStdinAndRunOn();
else createInterface({ input: process.stdin }).on("line", handle);
