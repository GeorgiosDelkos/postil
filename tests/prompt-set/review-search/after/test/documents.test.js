import assert from "node:assert/strict";
import { test } from "node:test";

import { searchReply } from "../src/api.js";
import { Documents } from "../src/documents.js";
import { Members } from "../src/members.js";

function library() {
  const members = new Members();
  members.add("ann", "sales");
  members.add("bob", "legal");

  const documents = new Documents(members);
  documents.save({ id: 1, group: "sales", title: "Offer", text: "Blue paint", changed: 1 });
  documents.save({ id: 2, group: "sales", title: "Order", text: "Paint, red", changed: 2 });
  documents.save({ id: 3, group: "legal", title: "Claim", text: "Paint on a car", changed: 3 });

  return documents;
}

const ids = (found) => found.map((document) => document.id);

test("finds what the user may read, the last changed first", () => {
  const documents = library();
  assert.deepEqual(ids(documents.search("ann", "paint")), [2, 1]);
  assert.deepEqual(ids(documents.search("bob", "paint")), [3]);
  assert.deepEqual(ids(documents.search("eve", "paint")), []);
});

test("the reply holds the first page and counts the rest", () => {
  const documents = library();
  assert.deepEqual(searchReply(documents, "bob", "PAINT"), {
    page: [{ id: 3, title: "Claim" }],
    more: 0,
  });
});

test("a search done again gives the same documents", () => {
  const documents = library();
  const first = documents.search("ann", "paint");
  assert.deepEqual(documents.search("ann", "Paint"), first);
  assert.deepEqual(ids(documents.search("bob", "paint")), [3]);
});

test("a document saved or deleted since is seen", () => {
  const documents = library();
  documents.search("ann", "paint");
  documents.save({ id: 4, group: "sales", title: "Bill", text: "Paint", changed: 4 });
  assert.deepEqual(ids(documents.search("ann", "paint")), [4, 2, 1]);

  documents.delete(2);
  assert.deepEqual(ids(documents.search("ann", "paint")), [4, 1]);
});
