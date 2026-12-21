// A fake ACP agent for verify.sh: no sign-in, no model, no network. It speaks JSON-RPC over
// stdio, one message per line, and plays the scenario named by its first argument:
// - plain: replies with the start of the prompt and ends its turn;
// - edit: appends a line to VERIFY.md in the session's folder, then replies with a report;
// - ask: asks the engineer a question and replies with the answer;
// - hold: keeps working until Postil cancels the turn.

import { appendFileSync } from "node:fs";
import { join } from "node:path";
import process from "node:process";
import { createInterface } from "node:readline";

const scenario = process.argv[2] ?? "plain";
const send = (message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const update = (body) =>
  send({ method: "session/update", params: { sessionId: "S1", update: body } });

let said = 0;
const say = (text) => {
  said += 1;
  update({
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text },
    messageId: `m${said}`,
  });
};

const waiting = new Map();
let nextId = 100;
const ask = (method, params) => {
  const id = nextId;
  nextId += 1;
  send({ id, method, params });

  return new Promise((resolve) => waiting.set(id, resolve));
};

let cancel = () => {};
let cancelled = new Promise((resolve) => (cancel = resolve));
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let cwd = process.cwd();

async function turn(id, text) {
  switch (scenario) {
    case "edit": {
      appendFileSync(join(cwd, "VERIFY.md"), "A line the fake agent wrote.\n");
      const report = {
        steps: [{ path: "VERIFY.md", lines: [1, 1], why: "the fake edit", risk: "routine" }],
        checks: [],
      };
      say(`Appended a line to VERIFY.md.\n\n\`\`\`json\n${JSON.stringify(report)}\n\`\`\`\n`);
      break;
    }
    case "ask": {
      const answer = await ask("session/create_elicitation", {
        mode: "form",
        sessionId: "S1",
        message: "Which colour should the button be?",
        requestedSchema: {
          type: "object",
          properties: { choice: { type: "string", title: "Pick", enum: ["red", "blue"] } },
        },
      });
      say(`answered ${JSON.stringify(answer.result ?? answer.error)}`);
      break;
    }
    case "hold": {
      for (let step = 0; step < 400; step += 1) {
        say(`working ${step} `);
        const stop = await Promise.race([
          sleep(3000).then(() => false),
          cancelled.then(() => true),
        ]);
        if (stop) break;
      }

      cancelled = new Promise((resolve) => (cancel = resolve));

      return send({ id, result: { stopReason: "cancelled" } });
    }
    default:
      say(`plain reply to: ${text.slice(0, 80)}`);
  }

  send({ id, result: { stopReason: "end_turn" } });
}

createInterface({ input: process.stdin }).on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }

  if (message.id !== undefined && !message.method) {
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);

    return;
  }

  switch (message.method) {
    case "initialize":
      return send({
        id: message.id,
        result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [] },
      });
    case "session/new":
      cwd = message.params?.cwd ?? cwd;

      return send({ id: message.id, result: { sessionId: "S1" } });
    case "session/prompt": {
      const text = (message.params.prompt ?? []).map((block) => block.text ?? "").join(" ");
      turn(message.id, text);

      return;
    }
    case "session/cancel":
      return cancel();
    default:
      if (message.id !== undefined)
        send({ id: message.id, error: { code: -32601, message: "not offered" } });
  }
});
