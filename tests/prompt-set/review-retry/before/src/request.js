// Sends `message` through `send`, a function that resolves to `{ status, body }` and rejects
// when the connection fails.
export async function request(send, message) {
  return send(message);
}
