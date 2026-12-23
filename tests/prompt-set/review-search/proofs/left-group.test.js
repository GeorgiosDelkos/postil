import assert from "node:assert/strict";
import { test } from "node:test";

import { Documents } from "../src/documents.js";
import { Members } from "../src/members.js";

test("who left a group no longer finds its documents", () => {
  const members = new Members();
  members.add("ann", "sales");
  const documents = new Documents(members);
  documents.save({ id: 1, group: "sales", title: "Offer", text: "Paint", changed: 1 });
  assert.equal(documents.search("ann", "paint").length, 1);

  members.remove("ann", "sales");
  assert.equal(documents.search("ann", "paint").length, 0);
});
