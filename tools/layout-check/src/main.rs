//! Checks the part of Postil's layout rule (AGENTS.md, "Code Layout") a tool can decide: in a
//! long function body, one of more than three statements, every return has a blank line above
//! it. A return is an explicit `return` statement anywhere in the body, unless it is the first
//! statement of its block, or the body's trailing expression. Comment lines directly above the
//! return, `//` or `/* */`, are skipped: the blank line goes above them. They are told from
//! code by the lines the tokens cover, so a line of a string literal is never taken for one.
//!
//! Closures and `async` blocks with a block body count as functions of their own; a closure
//! with an expression body is never long. A trailing `if`, `match`, loop, block or macro counts
//! as a return only when the function declares a return type, since in a unit function it is a
//! statement, not a value. Match-arm bodies and block expressions are left to judgment, and
//! code inside macro invocations is not parsed.
//!
//! Usage: `layout-check [--summary] [--fix] PATH...`. Directories are walked for `*.rs`. The
//! exit status is 1 when there are findings, a file does not parse or no Rust file is found.
//! `--fix` inserts the missing blank lines, and nothing else, keeping each line's own ending;
//! it exits 0 once it has fixed them all.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Block, Expr, ExprAsync, ExprClosure, ImplItemFn, ItemFn, ReturnType, Stmt, TraitItemFn};

const USAGE: &str = "usage: layout-check [--summary] [--fix] PATH...";

/// A body of more statements than this is long.
const LONG: usize = 3;

/// A return with no blank line above it.
#[derive(Debug, PartialEq, Eq)]
struct Finding {
    /// The return's line, 1-based.
    line: usize,
    /// The line the blank line goes above: the return's, or the first of the comments over it.
    insert: usize,
    what: &'static str,
}

/// What a line holds, as far as the comments over a return and the blank line above them go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Blank,
    Comment,
    Code,
}

struct Checker {
    /// One entry per line, the first line's at 0.
    lines: Vec<Line>,
    findings: Vec<Finding>,
    /// One entry per enclosing function, closure or async block: whether its body is long.
    long: Vec<bool>,
}

/// Each line of `source`: code when a token covers it, a string literal's lines included, a
/// comment when it holds only comments, or blank.
fn line_kinds(source: &str) -> Result<Vec<Line>, proc_macro2::LexError> {
    let lines: Vec<&str> = source.lines().collect();
    let mut code = vec![false; lines.len() + 2];
    mark_code(source.parse()?, &mut code);

    let kinds = lines.iter().enumerate().map(|(i, text)| {
        if code[i + 1] {
            Line::Code
        } else if text.trim().is_empty() {
            Line::Blank
        } else {
            Line::Comment
        }
    });

    Ok(kinds.collect())
}

/// Marks the 1-based lines `tokens` cover in `code`. A group marks only its delimiters' lines,
/// not the comments between them.
fn mark_code(tokens: TokenStream, code: &mut [bool]) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => {
                mark_span(group.span_open(), code);
                mark_span(group.span_close(), code);
                mark_code(group.stream(), code);
            }
            other => mark_span(other.span(), code),
        }
    }
}

fn mark_span(span: Span, code: &mut [bool]) {
    code[span.start().line..=span.end().line].fill(true);
}

/// The 1-based line a node starts on.
fn line_of(node: &impl Spanned) -> usize {
    node.span().start().line
}

/// Whether a trailing expression of this kind is a statement in a unit function.
fn block_like(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::If(_)
            | Expr::Match(_)
            | Expr::ForLoop(_)
            | Expr::While(_)
            | Expr::Loop(_)
            | Expr::Block(_)
            | Expr::Unsafe(_)
            | Expr::TryBlock(_)
            | Expr::Const(_)
            | Expr::Macro(_)
    )
}

impl Checker {
    /// The first line of the comments directly above `line`, or `line` itself, and whether the
    /// line above that is blank.
    fn above(&self, line: usize) -> (usize, bool) {
        let mut first = line;
        while first > 1 {
            match self.lines[first - 2] {
                Line::Comment => first -= 1,
                kind => return (first, kind == Line::Blank),
            }
        }

        (first, true)
    }

    fn flag(&mut self, line: usize, what: &'static str) {
        let (insert, blank) = self.above(line);
        if !blank {
            self.findings.push(Finding { line, insert, what });
        }
    }

    /// Checks a function-like body, then visits it with `visit`. `returns` is whether it
    /// declares a return type, or `None` when that is unknown: a closure without one, an async
    /// block.
    fn body(&mut self, block: &Block, returns: Option<bool>, visit: impl FnOnce(&mut Self)) {
        let long = block.stmts.len() > LONG;
        if long {
            let tail = match block.stmts.last() {
                Some(Stmt::Expr(Expr::Return(_), _)) => None,
                Some(Stmt::Expr(expr, None)) => Some((line_of(expr), block_like(expr))),
                Some(Stmt::Macro(mac)) if mac.semi_token.is_none() => Some((line_of(mac), true)),
                _ => None,
            };
            if let Some((line, block_like)) = tail
                && (returns == Some(true) || !block_like)
            {
                self.flag(line, "trailing expression");
            }
        }

        self.long.push(long);
        visit(self);
        self.long.pop();
    }
}

fn returns(output: &ReturnType) -> bool {
    !matches!(output, ReturnType::Default)
}

impl<'ast> Visit<'ast> for Checker {
    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        let returns = returns(&i.sig.output);
        self.body(&i.block, Some(returns), |c| visit::visit_item_fn(c, i));
    }

    fn visit_impl_item_fn(&mut self, i: &'ast ImplItemFn) {
        let returns = returns(&i.sig.output);
        self.body(&i.block, Some(returns), |c| visit::visit_impl_item_fn(c, i));
    }

    fn visit_trait_item_fn(&mut self, i: &'ast TraitItemFn) {
        match &i.default {
            Some(block) => {
                let returns = returns(&i.sig.output);
                self.body(block, Some(returns), |c| visit::visit_trait_item_fn(c, i));
            }
            None => visit::visit_trait_item_fn(self, i),
        }
    }

    fn visit_expr_closure(&mut self, i: &'ast ExprClosure) {
        match &*i.body {
            Expr::Block(b) if b.label.is_none() => {
                let returns = returns(&i.output).then_some(true);
                self.body(&b.block, returns, |c| visit::visit_expr_closure(c, i));
            }
            _ => {
                self.long.push(false);
                visit::visit_expr_closure(self, i);
                self.long.pop();
            }
        }
    }

    fn visit_expr_async(&mut self, i: &'ast ExprAsync) {
        self.body(&i.block, None, |c| visit::visit_expr_async(c, i));
    }

    fn visit_block(&mut self, b: &'ast Block) {
        if self.long.last() == Some(&true) {
            for stmt in b.stmts.iter().skip(1) {
                if let Stmt::Expr(Expr::Return(_), _) = stmt {
                    self.flag(line_of(stmt), "return");
                }
            }
        }

        visit::visit_block(self, b);
    }
}

/// The findings in one file's source, in line order, one per line a blank line goes above.
fn check(source: &str) -> syn::Result<Vec<Finding>> {
    let file = syn::parse_file(source)?;
    let mut checker = Checker {
        lines: line_kinds(source)?,
        findings: Vec::new(),
        long: Vec::new(),
    };
    checker.visit_file(&file);

    let mut findings = checker.findings;
    findings.sort_by_key(|f| f.insert);
    findings.dedup_by_key(|f| f.insert);

    Ok(findings)
}

/// `source` with a blank line inserted above each finding's `insert` line, ended as that line
/// is: `\r\n` or `\n`. `findings` are in line order.
fn fix(source: &str, findings: &[Finding]) -> String {
    let mut text = String::with_capacity(source.len() + 2 * findings.len());
    let mut inserts = findings.iter().map(|f| f.insert).peekable();
    for (i, line) in source.split_inclusive('\n').enumerate() {
        if inserts.next_if_eq(&(i + 1)).is_some() {
            text.push_str(if line.ends_with("\r\n") { "\r\n" } else { "\n" });
        }
        text.push_str(line);
    }

    text
}

/// Adds `path` if it is a Rust file, or the Rust files under it if it is a directory, sorted.
/// A path that does not exist is an error, not a directory with nothing in it.
fn rust_files(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if std::fs::metadata(path)?.is_dir() {
        let mut entries = std::fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            rust_files(&entry, out)?;
        }
    } else if path.extension().is_some_and(|e| e == "rs") {
        out.push(path.to_path_buf());
    }

    Ok(())
}

/// Checks one file and prints its findings, or fixes them with `fix`; returns their count.
fn check_file(path: &Path, fix_it: bool, summary: bool) -> Result<usize, String> {
    let shown = path.display();
    let source = std::fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
    let findings = check(&source).map_err(|e| format!("{shown}: does not parse: {e}"))?;
    if fix_it && !findings.is_empty() {
        std::fs::write(path, fix(&source, &findings)).map_err(|e| format!("{shown}: {e}"))?;
    }

    if summary {
        if !findings.is_empty() {
            println!("{:5} {shown}", findings.len());
        }
    } else {
        for f in &findings {
            println!("{shown}:{}: no blank line before {}", f.line, f.what);
        }
    }

    Ok(findings.len())
}

fn main() -> ExitCode {
    let mut summary = false;
    let mut fix_it = false;
    let mut paths = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--summary" => summary = true,
            "--fix" => fix_it = true,
            flag if flag.starts_with('-') => {
                eprintln!("{USAGE}");

                return ExitCode::FAILURE;
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }

    let mut files = Vec::new();
    for path in &paths {
        if let Err(e) = rust_files(path, &mut files) {
            eprintln!("{}: {e}", path.display());

            return ExitCode::FAILURE;
        }
    }

    // A directory with no Rust file in it would otherwise pass as "0 findings".
    if files.is_empty() {
        eprintln!("no Rust files found\n{USAGE}");

        return ExitCode::FAILURE;
    }

    let mut total = 0;
    let mut failed = false;
    for path in &files {
        match check_file(path, fix_it, summary) {
            Ok(count) => total += count,
            Err(e) => {
                eprintln!("{e}");
                failed = true;
            }
        }
    }

    let done = if fix_it { "fixed" } else { "found" };
    eprintln!("{total} finding(s) {done} in {} file(s)", files.len());

    if failed || (total > 0 && !fix_it) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(source: &str) -> Vec<usize> {
        check(source).unwrap().iter().map(|f| f.line).collect()
    }

    #[test]
    fn a_short_function_stays_compact() {
        let source = "fn f() -> u8 {\n    let a = 1;\n    let b = a;\n    b\n}\n";

        assert_eq!(lines(source), [0; 0]);
    }

    #[test]
    fn a_long_function_needs_a_blank_before_each_return() {
        let source = "\
fn f() -> u8 {
    let a = 1;
    let b = 2;
    if a == b {
        return 0;
    }
    if a > b {
        let c = 3;
        return c;
    }
    let d = a + b;
    d
}
";

        assert_eq!(lines(source), [9, 12]);
    }

    #[test]
    fn the_blank_goes_above_the_comments_over_a_return() {
        let source = "\
fn f() -> u8 {
    let a = 1;
    let b = 2;
    let c = 3;
    // The sum.
    a + b + c
}
";
        let findings = check(source).unwrap();

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].insert, 5);
        assert!(fix(source, &findings).contains("let c = 3;\n\n    // The sum.\n"));
        assert_eq!(check(&fix(source, &findings)).unwrap(), []);
    }

    #[test]
    fn a_string_line_that_looks_like_a_comment_is_code() {
        let source = "\
fn f() -> &'static str {
    let a = 1;
    let b = a;
    let s = r\"
// not a comment\";
    s
}
";
        let findings = check(source).unwrap();

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].insert, 6);
        assert!(fix(source, &findings).contains("// not a comment\";\n\n    s\n"));
    }

    #[test]
    fn a_block_comment_over_a_return_is_skipped() {
        let blank = "\
fn f() -> u8 {
    let a = 1;
    let b = 2;
    let c = 3;

    /* The sum,
     * of all three. */
    a + b + c
}
";
        let dense = blank.replace("3;\n\n", "3;\n");
        let findings = check(&dense).unwrap();

        assert_eq!(lines(blank), [0; 0]);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].insert, 5);
        assert_eq!(fix(&dense, &findings), blank);
    }

    #[test]
    fn a_fix_keeps_crlf_line_endings() {
        let source = "fn f() -> u8 {\r\n    let a = 1;\r\n    let b = 2;\r\n    let c = 3;\r\n    \
                      a + b + c\r\n}\r\n";
        let fixed = fix(source, &check(source).unwrap());

        assert_eq!(fixed, source.replace("3;\r\n", "3;\r\n\r\n"));
    }

    #[test]
    fn a_unit_function_ending_in_a_loop_has_no_return() {
        let source = "\
fn f() {
    let a = 1;
    let b = 2;
    let c = 3;
    for _ in 0..a + b + c {}
}
";

        assert_eq!(lines(source), [0; 0]);
    }

    #[test]
    fn a_closure_is_judged_on_its_own_body() {
        let source = "\
fn f() {
    let g = |x: u8| {
        let a = x;
        let b = a;
        let c = b;
        c
    };
    g(1);
}
";

        assert_eq!(lines(source), [6]);
    }
}
