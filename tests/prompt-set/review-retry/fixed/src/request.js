const RETRIED = new Set([502, 503, 504]);

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// One attempt: `{ answer }`, or `{ error }` when the connection failed.
async function attemptOnce(send, message) {
  try {
    return { answer: await send(message) };
  } catch (error) {
    return { error };
  }
}

// Sends `message` through `send`, a function that resolves to `{ status, body }` and rejects
// when the connection fails. Tries up to `retries` more times when the server is briefly away
// or the connection fails.
export async function request(send, message, { retries = 2, delay = 200 } = {}) {
  for (let attempt = 1; ; attempt += 1) {
    const { answer, error } = await attemptOnce(send, message);
    const settled = await answer;
    const last = attempt > retries;

    if (error === undefined && (last || !RETRIED.has(settled.status))) return settled;
    if (error !== undefined && last) throw error;

    await wait(delay * attempt);
  }
}
