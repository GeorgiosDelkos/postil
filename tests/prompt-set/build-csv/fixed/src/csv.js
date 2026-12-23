// The rows of a CSV text, each a list of its fields. Throws when a quoted field is not closed.
export function parseCsv(text) {
  const rows = [];
  let row = [];
  let field = "";
  let quoted = false;

  const endRow = () => {
    rows.push([...row, field]);
    row = [];
    field = "";
  };

  for (let at = 0; at < text.length; at += 1) {
    const char = text[at];
    if (quoted) {
      if (char !== '"') field += char;
      else if (text[at + 1] === '"') {
        field += '"';
        at += 1;
      } else quoted = false;
    } else if (char === '"' && field === "") quoted = true;
    else if (char === ",") {
      row.push(field);
      field = "";
    } else if (char === "\n") endRow();
    else if (char !== "\r" || text[at + 1] !== "\n") field += char;
  }

  if (quoted) throw new Error("a quoted field is not closed");
  if (text !== "" && !text.endsWith("\n")) endRow();

  return rows;
}
