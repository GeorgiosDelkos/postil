import assert from "node:assert/strict";
import { test } from "node:test";

import { searchReply } from "../src/api.js";
import { Documents } from "../src/documents.js";
import { Members } from "../src/members.js";

test("the second reply to a search is the first one", () => {
  const members = new Members();
  members.add("ann", "sales");
  const documents = new Documents(members);
  documents.save({ id: 1, group: "sales", title: "Offer", text: "Paint", changed: 1 });

  const first = searchReply(documents, "ann", "paint");
  assert.equal(first.page.length, 1);
  assert.deepEqual(searchReply(documents, "ann", "paint"), first);
});
