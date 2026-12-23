// The rows of a CSV text, each a list of its fields.
export function parseCsv(text) {
  if (text === "") return [];

  const lines = text.endsWith("\n") ? text.slice(0, -1) : text;

  return lines.split("\n").map((line) => line.split(","));
}
