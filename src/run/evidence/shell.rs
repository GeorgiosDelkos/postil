//! Reads a shell command as far as it takes to say what its success says of the checks in it.
//! Whatever is not surely understood reads as saying nothing.

use crate::run::log::names_a_check;

/// How the next command follows one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `|` or `|&`.
    Pipe,
    /// `;` or a line break.
    Next,
    /// `&`, also after the last command.
    Background,
}

/// One command of a line: its words, with no quotes and no redirections, and what follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    words: Vec<String>,
    then: Option<Then>,
}

/// A command line that was understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    parts: Vec<Part>,
}

/// Words that begin what this reader does not follow: compound commands, and those that run or
/// end something else.
const BEYOND: [&str; 21] = [
    "if", "for", "while", "until", "case", "select", "function", "{", "}", "!", "[[", "do", "then",
    "eval", "exec", "exit", "return", "trap", "alias", "wait", "xargs",
];

/// Commands beside a check whose own result says nothing of the work.
const HARMLESS: [&str; 22] = [
    "cd", "export", "set", "source", ".", "echo", "printf", "pwd", "ls", "cat", "head", "tail",
    "grep", "rg", "wc", "true", "sleep", "mkdir", "which", "date", "sort", "tee",
];

const HARMLESS_GIT: [&str; 6] = ["status", "diff", "log", "show", "add", "rev-parse"];

impl Part {
    fn first(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }

    fn harmless(&self) -> bool {
        let git = self.first() == "git"
            && (self.words.get(1)).is_some_and(|word| HARMLESS_GIT.contains(&word.as_str()));

        git || HARMLESS.contains(&self.first()) || self.words.iter().all(|word| word.contains('='))
    }

    fn is_check(&self) -> bool {
        names_a_check(self.words.iter().map(String::as_str))
    }

    /// The script it hands a shell: `bash -lc '…'`. `Err` for a shell run any other way than on a
    /// file.
    fn script(&self) -> Result<Option<&str>, ()> {
        let bin = self.first().rsplit('/').next().unwrap_or_default();
        if !matches!(bin, "sh" | "bash" | "zsh" | "dash") {
            return Ok(None);
        }

        let flags = self.words.get(1).map_or("", String::as_str);
        if !flags.starts_with('-') {
            return Ok(None);
        }

        let plain = flags.ends_with('c') && !flags.starts_with("--");

        match self.words.get(2) {
            Some(script) if plain => Ok(Some(script)),
            _ => Err(()),
        }
    }
}

impl Line {
    /// Reads `command`; `None` when it is not surely understood.
    pub(super) fn read(command: &str) -> Option<Self> {
        // One the log holds only the start of.
        if command.ends_with(" bytes in all)") {
            return None;
        }

        let mut parts = Vec::new();
        for part in Reader::new(command).parts()? {
            if BEYOND.contains(&part.first()) {
                return None;
            }

            let Some(script) = part.script().ok()? else {
                parts.push(part);
                continue;
            };
            let mut inner = Self::read(script)?;
            if !inner.shows_its_result() {
                return None;
            }

            // The script succeeds only when each of its commands did.
            let last = inner.parts.len().checked_sub(1)?;
            for (at, each) in inner.parts.iter_mut().enumerate() {
                each.then = if at == last {
                    part.then
                } else {
                    Some(Then::And)
                };
            }
            parts.append(&mut inner.parts);
        }

        (!parts.is_empty()).then_some(Self { parts })
    }

    /// The commands that do the work: all but the harmless ones, or all when there is no other.
    fn work(&self) -> impl Iterator<Item = (usize, &Part)> {
        let any = self.parts.iter().any(|part| !part.harmless());

        let parts = self.parts.iter().enumerate();
        parts.filter(move |(_, part)| !any || !part.harmless())
    }

    /// Whether its success says that each command that does its work succeeded. After `&&` it does;
    /// not once `;`, `&` or a line break lets it go on, `||` stands in the same list, or its output
    /// is piped on without `pipefail`.
    pub(super) fn shows_its_result(&self) -> bool {
        self.work().all(|(at, part)| {
            let ends = |then: Option<Then>| matches!(then, Some(Then::Next | Then::Background));
            let from = self.parts[..at]
                .iter()
                .rposition(|before| ends(before.then))
                .map_or(0, |end| end + 1);
            let after = &self.parts[at..];
            let alone = after
                .iter()
                .all(|each| !ends(each.then) && each.then != Some(Then::Or));
            let chosen = self.parts[from..at]
                .iter()
                .any(|before| before.then == Some(Then::Or));

            alone && !chosen && (part.then != Some(Then::Pipe) || self.pipes_fail_at(at))
        })
    }

    /// Whether `set -o pipefail`, or `set -euo pipefail`, was run before the command at `at`.
    fn pipes_fail_at(&self, at: usize) -> bool {
        self.parts[..at].iter().any(|part| {
            let words: Vec<&str> = part.words.iter().map(String::as_str).collect();

            matches!(words[..], ["set", flags, "pipefail"]
                if flags.starts_with('-') && flags.ends_with('o'))
                && matches!(part.then, Some(Then::Next | Then::And))
        })
    }

    pub(super) fn has_check(&self) -> bool {
        self.parts.iter().any(Part::is_check)
    }

    fn folders(&self) -> impl Iterator<Item = &[String]> {
        self.parts
            .iter()
            .filter(|part| part.first() == "cd")
            .map(|part| &part.words[..])
    }

    /// Whether each command that does its work ran in one of `passed`, or a wider one did: in the
    /// same folder, the same command, or the same with fewer names of tests to run.
    pub(super) fn is_covered_by(&self, passed: &[&Self]) -> bool {
        self.work().all(|(_, part)| {
            passed
                .iter()
                .filter(|line| line.folders().eq(self.folders()))
                .any(|line| {
                    line.work()
                        .any(|(_, wide)| covers(&wide.words, &part.words))
                })
        })
    }
}

/// Whether `wide` checks all that `narrow` does.
fn covers(wide: &[String], narrow: &[String]) -> bool {
    if wide == narrow {
        return true;
    }

    let plain = |words: &[String], start: &[&str]| words.iter().take(2).eq(start.iter());
    if plain(narrow, &["cargo", "fmt"]) {
        // What `--check` found is put right by the same command without it.
        let checked = narrow.iter().filter(|w| *w != "--check" && *w != "--");

        return checked.eq(wide.iter());
    }

    // `cargo test one` names a test. After an option a word may be its value, and other tools'
    // words name what they check in ways of their own.
    plain(narrow, &["cargo", "test"])
        && wide.iter().eq(["cargo", "test"].iter())
        && !narrow.iter().any(|word| word.starts_with(['-', '+']))
}

/// Whether `command` runs a check of a kind Postil knows. One that is not understood does when any
/// piece of it may.
pub(super) fn runs_a_check(command: &str) -> bool {
    if let Some(line) = Line::read(command) {
        return line.has_check();
    }

    command
        .split(['\n', ';', '|', '&', '(', ')', '{', '}', '\'', '"'])
        .any(|piece| {
            let led = |word: &&str| BEYOND.contains(word) || *word == "else";

            names_a_check(piece.split_whitespace().skip_while(led))
        })
}

struct Reader<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    parts: Vec<Part>,
    words: Vec<String>,
    /// The word being read; `Some` but empty for `''`.
    word: Option<String>,
    /// The next word names a file, or a here-document's end, and is no word of the command.
    target: Option<Target>,
    heredocs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    File,
    Heredoc,
}

impl<'a> Reader<'a> {
    fn new(command: &'a str) -> Self {
        Self {
            rest: command.chars().peekable(),
            parts: Vec::new(),
            words: Vec::new(),
            word: None,
            target: None,
            heredocs: Vec::new(),
        }
    }

    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn end_word(&mut self) {
        if let Some(word) = self.word.take() {
            match self.target.take() {
                Some(Target::File) => {}
                Some(Target::Heredoc) => self.heredocs.push(word),
                None => self.words.push(word),
            }
        }
    }

    /// Ends the command read, which `then` follows. `None` for an operator with nothing before it.
    fn end_part(&mut self, then: Then) -> Option<()> {
        self.end_word();
        if self.words.is_empty() {
            // A line break after an operator, or an empty line, is none.
            return (then == Then::Next).then_some(());
        }

        let words = std::mem::take(&mut self.words);
        self.parts.push(Part {
            words,
            then: Some(then),
        });

        Some(())
    }

    fn follows(&mut self, c: char) -> bool {
        self.rest.next_if_eq(&c).is_some()
    }

    fn parts(mut self) -> Option<Vec<Part>> {
        while let Some(c) = self.rest.next() {
            match c {
                '\\' => match self.rest.next()? {
                    '\n' => {}
                    escaped => self.push(escaped),
                },
                '\'' => self.single_quoted()?,
                '"' => self.double_quoted()?,
                '`' | '(' | ')' => return None,
                '#' if self.word.is_none() => while self.rest.next_if(|c| *c != '\n').is_some() {},
                '\n' => {
                    self.end_part(Then::Next)?;
                    self.skip_heredocs()?;
                }
                ';' => self.end_part(Then::Next)?,
                '|' if self.follows('|') => self.end_part(Then::Or)?,
                '|' => {
                    self.follows('&');
                    self.end_part(Then::Pipe)?;
                }
                '&' if self.follows('&') => self.end_part(Then::And)?,
                '&' if self.follows('>') => {
                    self.end_word();
                    self.follows('>');
                    self.target = Some(Target::File);
                }
                '&' => self.end_part(Then::Background)?,
                '>' | '<' => self.redirect(c),
                c if c.is_whitespace() => self.end_word(),
                c => self.push(c),
            }
        }

        self.end_word();
        if self.target.is_some() || !self.heredocs.is_empty() {
            return None;
        }

        if self.words.is_empty() {
            // Nothing follows the last command after `;`; after `&&` or `|` something must.
            let last = self.parts.last_mut()?;
            match last.then {
                Some(Then::Next) => last.then = None,
                Some(Then::Background) => {}
                _ => return None,
            }
        } else {
            let words = std::mem::take(&mut self.words);
            self.parts.push(Part { words, then: None });
        }

        Some(self.parts)
    }

    fn single_quoted(&mut self) -> Option<()> {
        self.word.get_or_insert_default();
        loop {
            match self.rest.next()? {
                '\'' => return Some(()),
                c => self.push(c),
            }
        }
    }

    fn double_quoted(&mut self) -> Option<()> {
        self.word.get_or_insert_default();
        loop {
            match self.rest.next()? {
                '"' => return Some(()),
                '`' => return None,
                '$' if self.rest.peek() == Some(&'(') => return None,
                '\\' => match self.rest.next()? {
                    '\n' => {}
                    c @ ('"' | '\\' | '$' | '`') => self.push(c),
                    c => {
                        self.push('\\');
                        self.push(c);
                    }
                },
                c => self.push(c),
            }
        }
    }

    /// Reads on from a redirection's `>` or `<`, up to the word it names.
    fn redirect(&mut self, sign: char) {
        // `2>`: the number is no word.
        if let Some(word) = &self.word
            && word.chars().all(|c| c.is_ascii_digit())
        {
            self.word = None;
        }

        self.end_word();
        let heredoc = sign == '<' && self.follows('<');
        if heredoc && !self.follows('<') {
            self.follows('-');
            self.target = Some(Target::Heredoc);

            return;
        }

        if sign == '>' && !self.follows('>') {
            self.follows('|');
        }
        self.follows('&');
        self.target = Some(Target::File);
    }

    /// Passes over the here-documents begun on the line just ended.
    fn skip_heredocs(&mut self) -> Option<()> {
        for end in std::mem::take(&mut self.heredocs) {
            loop {
                self.rest.peek()?;
                let mut line = String::new();
                while let Some(c) = self.rest.next_if(|c| *c != '\n') {
                    line.push(c);
                }
                self.rest.next();
                if line.trim_start_matches('\t') == end {
                    break;
                }
            }
        }

        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shows(command: &str) -> bool {
        Line::read(command).is_some_and(|line| line.shows_its_result())
    }

    #[test]
    fn only_a_command_surely_understood_shows_its_result() {
        for shown in [
            "cargo test",
            "cargo test 2>&1",
            "cargo test &> out.txt",
            "cargo test > 'a file' 2>/dev/null",
            "cargo fmt && cargo test",
            "cd ui; npm test",
            "cd ui && \\\n npm test",
            "git status; cargo test;",
            "cargo test -- 'a|b; c'",
            "cargo test # don't stop",
            "set -o pipefail; cargo test | tail",
            "set -euo pipefail\ncargo test 2>&1 | tail -5",
            "bash -lc 'cd ui && npm test'",
            "cat > a.txt <<'EOF'\ncargo test || true\nEOF\ncargo test",
            "RUST_LOG=debug cargo test",
        ] {
            assert!(shows(shown), "{shown}");
        }

        for hidden in [
            "cargo test 2>&1 | tail -20",
            "cargo test || true",
            "true || cargo test",
            "cargo fmt && cargo test || true",
            "cargo test; git diff",
            "cargo test\ngit diff",
            "cargo test # don't stop\ngit diff",
            "cargo test &",
            "cargo test & wait",
            "make test; cargo fmt --check",
            "python -m pytest; ruff check .",
            "uv run pytest | tail; ruff check .",
            "cargo test pipefail | tail",
            "cargo test | tail; set -o pipefail",
            "cargo test -- \"a\\\"b\" | tail",
            "sh -c 'cd ui && npm test || true'",
            "bash -c 'cd ui; npm test | tail'",
            "bash -x -c 'cargo test'",
            "for i in 1 2; do cargo test; done",
            "! cargo test",
            "(cargo test)",
            "echo $(cargo test)",
            "echo \"$(cargo test)\"",
            "echo `cargo test`",
            "cargo test 'unclosed",
            "cargo test <<EOF\nnever ends",
            "cargo test &&",
            "| cargo test",
            "",
        ] {
            assert!(!shows(hidden), "{hidden}");
        }
    }

    #[test]
    fn a_check_is_found_wherever_the_command_runs_it() {
        for check in [
            "cargo test",
            "cd ui\nnpm test",
            "git status\ncargo test",
            "bash -c 'cd ui && npm test'",
            "sh -c 'cargo test | tail'",
            "for i in 1 2; do cargo test; done",
            "(cargo test)",
            "if cargo clippy; then echo ok; fi",
        ] {
            assert!(runs_a_check(check), "{check}");
        }

        for other in [
            "git status",
            "echo cargo test",
            "rg 'cargo test' docs",
            "cat > run.sh <<'EOF'\ncargo test\nEOF",
        ] {
            assert!(!runs_a_check(other), "{other}");
        }
    }

    #[test]
    fn only_the_same_check_or_all_the_tests_cover_one() {
        let covered = |narrow: &str, passed: &[&str]| {
            let passed: Vec<Line> = passed.iter().map(|p| Line::read(p).unwrap()).collect();
            let passed: Vec<&Line> = passed.iter().collect();

            Line::read(narrow).unwrap().is_covered_by(&passed)
        };
        for (narrow, passed) in [
            ("cargo test 2>&1 | tail", &["cargo test"][..]),
            ("cargo test one", &["cargo test"]),
            ("cargo fmt --check", &["cargo fmt"]),
            ("cargo fmt --all -- --check", &["cargo fmt --all"]),
            (
                "cargo test && cargo clippy",
                &["cargo clippy", "cargo test"],
            ),
            ("cd ui && npm test", &["cd ui; npm test"]),
        ] {
            assert!(covered(narrow, passed), "{narrow}");
        }

        for (narrow, passed) in [
            ("cargo test && cargo clippy", &["cargo test"][..]),
            ("cargo clippy -- -D warnings", &["cargo clippy"]),
            ("cargo test --workspace", &["cargo test"]),
            ("cargo test --all-features", &["cargo test"]),
            ("cargo test -p one", &["cargo test"]),
            ("cargo test", &["cargo test one"]),
            ("cd ui && npm test", &["npm test"]),
            ("pytest a.py", &["pytest"]),
        ] {
            assert!(!covered(narrow, passed), "{narrow}");
        }
    }
}
