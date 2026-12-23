// A line is `id;name;parent`, the last one empty for a category at the top.
export function parseRow(line) {
  const [id, name, parent] = line.split(";").map((field) => field.trim());
  if (!id || !name) throw new Error(`not a category: ${line}`);

  return { id, name, parent: parent || null };
}
