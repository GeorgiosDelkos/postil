const PAGE = 20;

// The reply to a search: the first documents found, and how many more there are.
export function searchReply(documents, user, words) {
  const found = documents.search(user, words);
  const page = found.splice(0, PAGE);

  return { page: page.map(({ id, title }) => ({ id, title })), more: found.length };
}
