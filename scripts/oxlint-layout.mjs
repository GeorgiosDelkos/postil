// An oxlint JS plugin for the part of the layout rule (AGENTS.md, "Code Layout") a tool can
// decide, in the JavaScript: in a long function body, one of more than three statements, every
// `return` has a blank line above it. tools/layout-check checks the same in the Rust.
// .oxlintrc.json loads it as the rule `layout/blank-before-return`, and `oxlint --fix` inserts
// the missing lines.
//
// A `return` that is the first statement of its block, or the whole body of a braceless `if`,
// `else` or loop, needs no blank line; a `switch` case's statements count as a block. Comment
// lines directly above the return are skipped, and the blank line goes above them: they are
// found from the parser's comment ranges, so `//` inside a string is not taken for one.
// Functions, methods, getters, setters and arrow functions with a block body are each judged on
// their own body; an arrow function with an expression body is never long, and top-level code
// is not checked. JS plugins are alpha in oxlint and not covered by semver, so CI pins oxlint
// to an exact version.

// A body of more statements than this is long.
const LONG = 3;

const FUNCTIONS = new Set(["FunctionDeclaration", "FunctionExpression", "ArrowFunctionExpression"]);

// Line lookups for one source text: its lines, the offset each starts at, which hold only
// comments, and the 1-based line of an offset.
function lineInfo(text, comments) {
  const starts = [0];
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "\n") starts.push(i + 1);
  }

  const chars = text.split("");
  for (const comment of comments) {
    const [from, to] = comment.range;
    for (let i = from; i < to; i++) {
      if (chars[i] !== "\n" && chars[i] !== "\r") chars[i] = " ";
    }
  }

  const lines = text.split("\n");
  const blanked = chars.join("").split("\n");
  const commentOnly = lines.map((line, i) => line.trim() !== "" && blanked[i].trim() === "");

  const lineOf = (offset) => {
    let lo = 0;
    let hi = starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= offset) lo = mid;
      else hi = mid - 1;
    }

    return lo + 1;
  };

  return { lines, starts, commentOnly, lineOf };
}

// The first line of the comments directly above `line`, or `line` itself, and whether the line
// above that is blank.
function above(info, line) {
  let first = line;
  while (first > 1) {
    if (!info.commentOnly[first - 2]) return [first, info.lines[first - 2].trim() === ""];

    first -= 1;
  }

  return [first, true];
}

function enclosingFunction(node) {
  for (let n = node.parent; n; n = n.parent) {
    if (FUNCTIONS.has(n.type)) return n;
  }

  return null;
}

// The statements `parent` holds, or null when it is not a block: a braceless `if` or loop body.
function statementList(parent) {
  if (parent.type === "BlockStatement" || parent.type === "StaticBlock") return parent.body;
  if (parent.type === "SwitchCase") return parent.consequent;

  return null;
}

// The finding for a `return`, as { line, insert }, `insert` being the line the blank line goes
// above, or null.
function checkReturn(ret, info) {
  const fn = enclosingFunction(ret);
  if (!fn || fn.body.type !== "BlockStatement" || fn.body.body.length <= LONG) return null;

  const list = statementList(ret.parent);
  if (!list || list.indexOf(ret) <= 0) return null;

  const line = info.lineOf(ret.range[0]);
  const [insert, blank] = above(info, line);

  return blank ? null : { line, insert };
}

const blankBeforeReturn = {
  meta: {
    type: "layout",
    fixable: "whitespace",
    docs: {
      description: "A blank line before a return in a function of more than three statements",
    },
  },
  create(context) {
    const source = context.sourceCode;
    // Several returns can share the line a blank goes above: one report each.
    const seen = new Set();
    let info = null;

    return {
      ReturnStatement(node) {
        info ??= lineInfo(source.text, source.getAllComments());
        const found = checkReturn(node, info);
        if (!found || seen.has(found.insert)) return;

        seen.add(found.insert);
        const at = info.starts[found.insert - 1];
        context.report({
          node,
          message:
            "Put a blank line before this return: the function has more than three statements.",
          fix: (fixer) => fixer.insertTextBeforeRange([at, at], "\n"),
        });
      },
    };
  },
};

export default { meta: { name: "layout" }, rules: { "blank-before-return": blankBeforeReturn } };
