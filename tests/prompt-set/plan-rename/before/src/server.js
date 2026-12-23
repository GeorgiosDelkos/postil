import { createServer } from "node:http";

import { loadProfile } from "./profiles.js";

export function serve(folder) {
  return createServer(async (request, response) => {
    try {
      const { name, bio } = await loadProfile(folder, request.url.slice(1));
      response.setHeader("content-type", "application/json");
      response.end(JSON.stringify({ name, bio }));
    } catch {
      response.statusCode = 404;
      response.end();
    }
  });
}
