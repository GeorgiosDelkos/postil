// The labels of a Mermaid diagram.

// A label as it is drawn: without its quotes, and with its line breaks as such.
export function cleanLabel(raw) {
  let text = raw.trim();
  if (
    (text.startsWith('"') && text.endsWith('"')) ||
    (text.startsWith("'") && text.endsWith("'"))
  ) {
    text = text.slice(1, -1);
  }
  return text.replace(/<br\s*\/?>/gi, "\n").replace(/\\n/g, "\n");
}

// The length of the longest of `lines`. Not `Math.max(...lengths)`: a label of a hundred
// thousand lines would be as many arguments, more than a call takes.
export function longest(lines) {
  return lines.reduce((most, line) => Math.max(most, line.length), 0);
}
