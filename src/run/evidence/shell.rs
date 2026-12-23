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

/// One command of a line, and what follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    /// Its words, with no quotes and no redirections; none for a script.
    words: Vec<String>,
    /// The script it hands a shell: `bash -lc '…'`.
    script: Option<Line>,
    then: Option<Then>,
}

/// A command line that was understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    parts: Vec<Part>,
    /// Whether the shell was started with `-o pipefail`.
    pipefail: bool,
}

/// What a line does with `git stash`.
#[derive(Debug, Default)]
pub(super) struct Stashes {
    /// Whether the work's changes are put away once it ends.
    pub(super) away: bool,
    /// Whether one of its commands puts them away.
    pub(super) puts: bool,
    /// Whether one of its commands does its work without them.
    pub(super) apart: bool,
}

/// A command that did a line's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Work {
    /// The variables set for it alone, and the options of an `env` before it.
    set: Vec<String>,
    /// Its words, less those that only start it ([`bare`]).
    words: Vec<String>,
    /// What ran before it in the line and changes what it checks: the folder, the environment,
    /// the commit.
    context: Vec<Vec<String>>,
}

/// Words that begin what this reader does not follow: compound commands, and those that run or
/// end something else.
const BEYOND: [&str; 22] = [
    "if", "for", "while", "until", "case", "select", "function", "{", "}", "!", "[[", "do", "then",
    "else", "eval", "exec", "exit", "return", "trap", "alias", "wait", "xargs",
];

/// Commands beside a check whose own result says nothing of the work.
const HARMLESS: [&str; 29] = [
    "cd", "export", "set", "source", ".", "echo", "printf", "pwd", "ls", "cat", "head", "tail",
    "grep", "rg", "wc", "true", "sleep", "mkdir", "which", "date", "sort", "tee", "sed", "awk",
    "uniq", "cut", "tr", "jq", "command",
];

const HARMLESS_GIT: [&str; 6] = ["status", "diff", "log", "show", "add", "rev-parse"];

/// Those that are work, but leave the files as they are.
const FILES_KEPT: [&str; 3] = ["commit", "push", "fetch"];

/// Commands that change what those after them check.
const CONTEXT: [&str; 7] = ["cd", "pushd", "popd", "export", "unset", "source", "."];

/// How this reader writes the root of the worktree, where an agent's shell starts.
const ROOT: &str = "//";

/// How an agent names it.
const TO_THE_ROOT: [&str; 2] = [
    "\"$(git rev-parse --show-toplevel)\"",
    "$(git rev-parse --show-toplevel)",
];

fn is_shell(word: &str) -> bool {
    let bin = word.rsplit('/').next().unwrap_or_default();

    matches!(bin, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")
}

fn sets(word: &str) -> bool {
    let name = word.split_once('=').map_or("", |(name, _)| name);

    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The words of `words` from the first that is no option on, an option in `valued` with its
/// value.
fn past_options<'a>(mut words: &'a [String], valued: &[&str]) -> &'a [String] {
    while let [first, rest @ ..] = words {
        if !first.starts_with('-') {
            break;
        }

        words = if valued.contains(&first.as_str()) {
            rest.get(1..).unwrap_or_default()
        } else {
            rest
        };
    }

    words
}

/// `words` from the command itself on: past the variables set for it, and past what starts it and
/// ends as it does, such as `timeout 60`.
fn bare(mut words: &[String]) -> &[String] {
    while let [first, rest @ ..] = words {
        words = match first.rsplit('/').next().unwrap_or_default() {
            _ if sets(first) => rest,
            "env" => past_options(rest, &["-u", "--unset", "-C", "--chdir"]),
            "nice" => past_options(rest, &["-n"]),
            "npx" => past_options(rest, &["-p", "--package"]),
            // `command -v pytest` asks where it is.
            "command" if rest.first().is_some_and(|word| word.starts_with('-')) => break,
            "time" | "nohup" | "command" => past_options(rest, &[]),
            "timeout" | "gtimeout" => {
                let limit = past_options(rest, &["-k", "--kill-after", "-s", "--signal"]);

                limit.get(1..).unwrap_or_default()
            }
            _ => break,
        };
    }

    words
}

/// The words of a `git` command from its own command on, past `-C <folder>`; none of another.
fn git_words(words: &[String]) -> &[String] {
    let [git, rest @ ..] = words else {
        return &[];
    };
    if git != "git" {
        return &[];
    }

    past_options(rest, &["-C", "-c", "--git-dir", "--work-tree"])
}

/// Whether `command`, which is not understood, may stash the work's changes.
pub(super) fn may_stash(command: &str) -> bool {
    let words: Vec<&str> = command
        .split(|c: char| !c.is_ascii_alphanumeric())
        .collect();

    words.contains(&"git") && words.contains(&"stash")
}

fn is_check(words: &[String]) -> bool {
    names_a_check(bare(words).iter().map(String::as_str))
}

/// The `words` of a shell's own command: its script, and whether it was started with
/// `-o pipefail`. `None` for a shell started in any other way.
fn script_of(words: &[String]) -> Option<(&str, bool)> {
    let mut rest = words.get(1..)?.iter().map(String::as_str);
    let (mut script, mut pipefail) = (false, false);
    loop {
        let word = rest.next()?;
        let Some(flags) = word.strip_prefix('-') else {
            return (script && rest.next().is_none()).then_some((word, pipefail));
        };
        if flags.is_empty() || !flags.chars().all(|c| "ceilouvx".contains(c)) {
            return None;
        }

        script |= flags.contains('c');
        if flags.contains('o') {
            pipefail |= rest.next()? == "pipefail";
        }
    }
}

impl Part {
    fn first(&self) -> &str {
        bare(&self.words).first().map_or("", String::as_str)
    }

    fn harmless(&self) -> bool {
        if let Some(script) = &self.script {
            return script.parts.iter().all(Self::harmless);
        }

        let command = bare(&self.words);
        let git = git_words(command)
            .first()
            .is_some_and(|word| HARMLESS_GIT.contains(&word.as_str()));

        command.is_empty() || git || HARMLESS.contains(&self.first())
    }

    /// Whether it changes what a command after it checks.
    fn is_context(&self) -> bool {
        let kept = |word: &String| FILES_KEPT.contains(&word.as_str());
        let git = self.first() == "git"
            && !self.harmless()
            && !bare(&self.words).get(1).is_some_and(kept);

        bare(&self.words).is_empty() || git || CONTEXT.contains(&self.first())
    }

    /// Adds to `context` what it changes for the commands after it. A folder named from `root` on
    /// is the same however it is written, and takes the place of those gone to before.
    fn leave_in(&self, context: &mut Vec<Vec<String>>, root: Option<&str>) {
        if self.words.is_empty() || !self.is_context() {
            return;
        }

        let [cd, to] = &self.words[..] else {
            return context.push(self.words.clone());
        };
        if cd != "cd" || !to.starts_with('/') {
            if to != "." {
                context.push(self.words.clone());
            }

            return;
        }

        context.retain(|words| words.first().is_none_or(|word| word != "cd"));
        let to = to.trim_end_matches('/');
        let below = root.and_then(|root| to.strip_prefix(root.trim_end_matches('/')));
        let to = match below {
            Some(below) if below.is_empty() || below.starts_with('/') => {
                below.trim_start_matches('/')
            }
            _ => to,
        };
        if !to.is_empty() {
            context.push(vec![cd.clone(), to.to_owned()]);
        }
    }

    /// Whether it is work that is surely no check: what a clean run after it need not do again.
    fn is_chore(words: &[String]) -> bool {
        let words: Vec<&str> = words.iter().take(2).map(String::as_str).collect();

        matches!(
            words[..],
            [
                "git" | "gh" | "cp" | "mv" | "rm" | "touch" | "chmod" | "ln" | "kill" | "pkill",
                ..
            ] | [
                "npm" | "pnpm" | "yarn" | "bun" | "pip" | "pip3",
                "install" | "ci" | "i" | "add"
            ]
        )
    }
}

impl Line {
    /// Reads `command`; `None` when it is not surely understood.
    pub(super) fn read(command: &str) -> Option<Self> {
        // One the log holds only the start of.
        if command.ends_with(" bytes in all)") {
            return None;
        }

        let command = TO_THE_ROOT
            .iter()
            .fold(command.to_owned(), |command, root| {
                command.replace(&format!("cd {root}"), &format!("cd {ROOT}"))
            });
        let mut parts = Reader::new(&command).parts()?;
        for part in &mut parts {
            let words = bare(&part.words);
            let first = words.first().map_or("", String::as_str);
            if BEYOND.contains(&first) {
                return None;
            }

            if is_shell(first) {
                // A shell run on a file is a command like any other.
                let plain = |flag: &&String| {
                    let flags = flag.strip_prefix('-');

                    flags.is_some_and(|f| !f.is_empty() && f.chars().all(|c| "eilnuvx".contains(c)))
                };
                let file = words.iter().skip(1).find(|word| !plain(word));
                if file.is_some_and(|file| !file.starts_with(['-', '+'])) {
                    continue;
                }

                let (script, pipefail) = script_of(words)?;
                let mut script = Self::read(script)?;
                script.pipefail = pipefail;
                part.script = Some(script);
            } else if part.words.iter().any(|word| is_shell(word)) {
                return None;
            }
        }

        (!parts.is_empty()).then_some(Self {
            parts,
            pipefail: false,
        })
    }

    /// Whether its success says that each command that does its work succeeded. After `&&` it does;
    /// not once `;`, `&` or a line break lets it go on, `||` stands in the same list, or its output
    /// is piped on without `pipefail`.
    pub(super) fn shows_its_result(&self) -> bool {
        let any = self.parts.iter().any(|part| !part.harmless());

        let mut parts = self.parts.iter().enumerate();
        parts.all(|(at, part)| (any && part.harmless()) || self.shows(at, part))
    }

    fn shows(&self, at: usize, part: &Part) -> bool {
        let ends = |then: Option<Then>| matches!(then, Some(Then::Next | Then::Background));
        let from = self.parts[..at]
            .iter()
            .rposition(|before| ends(before.then))
            .map_or(0, |end| end + 1);
        // Under `set -e` the line ends where its pipe fails, unless it stands before an `&&`.
        let last = self.parts[at..]
            .iter()
            .find(|each| each.then != Some(Then::Pipe));
        let stops = self.stops_at(at) && last.is_some_and(|last| last.then == Some(Then::Next));
        let alone = stops
            || self.parts[at..]
                .iter()
                .all(|each| !ends(each.then) && each.then != Some(Then::Or));
        let chosen = self.parts[from..at]
            .iter()
            .any(|before| before.then == Some(Then::Or));
        let piped = part.then == Some(Then::Pipe) && !self.pipes_fail_at(at);

        alone && !chosen && !piped && part.script.as_ref().is_none_or(Self::shows_its_result)
    }

    /// Whether pipes fail with any of their commands at the one at `at`: `set -o pipefail`, or
    /// `set -euo pipefail`, ran before it.
    fn pipes_fail_at(&self, at: usize) -> bool {
        self.last_set(at, |words| match words {
            [flags, option] if option == "pipefail" && flags.ends_with('o') => Some(flags),
            _ => None,
        })
        .unwrap_or(self.pipefail)
    }

    /// Whether the line ends at a command that fails, at the one at `at`: `set -e` ran before it.
    fn stops_at(&self, at: usize) -> bool {
        self.last_set(at, |words| match words {
            [flags, option] if option == "errexit" && flags.ends_with('o') => Some(flags),
            _ => words
                .iter()
                .rfind(|word| word.starts_with(['-', '+']) && word.contains('e')),
        })
        .unwrap_or_default()
    }

    /// Whether the last `set` before the command at `at` with the flags `of` finds in its words
    /// turned them on, surely; `None` when there is no such `set`.
    fn last_set(&self, at: usize, of: impl Fn(&[String]) -> Option<&String>) -> Option<bool> {
        self.parts[..at].iter().rev().find_map(|part| {
            let [set, words @ ..] = &part.words[..] else {
                return None;
            };
            let flags = of(words).filter(|_| set == "set")?;
            let surely = matches!(part.then, Some(Then::Next | Then::And));

            Some(flags.starts_with('-') && surely)
        })
    }

    /// What it does with `git stash`, run while the work's changes were `away` or not.
    pub(super) fn stashes(&self, away: bool) -> Stashes {
        let mut stashes = Stashes {
            away,
            ..Stashes::default()
        };
        for (at, part) in self.parts.iter().enumerate() {
            // One whose result the line hides may have failed.
            let shows = self.shows(at, part);
            if let Some(script) = &part.script {
                let inner = script.stashes(stashes.away);
                stashes = Stashes {
                    away: inner.away || (stashes.away && !shows),
                    puts: stashes.puts || inner.puts,
                    apart: stashes.apart || inner.apart,
                };
                continue;
            }

            let words: Vec<&str> = git_words(bare(&part.words))
                .iter()
                .map(String::as_str)
                .collect();
            match words[..] {
                ["stash", "pop" | "apply" | "branch", ..] => stashes.away &= !shows,
                [
                    "stash",
                    "list" | "show" | "drop" | "clear" | "create" | "store",
                    ..,
                ] => {}
                ["stash", ..] => {
                    stashes.away = true;
                    stashes.puts = true;
                }
                _ => stashes.apart |= stashes.away && !part.harmless(),
            }
        }

        stashes
    }

    /// Adds to `work` what the line did after `context`: every command of it that is not harmless.
    fn work_after(&self, mut context: Vec<Vec<String>>, root: Option<&str>, work: &mut Vec<Work>) {
        for part in &self.parts {
            if let Some(script) = &part.script {
                script.work_after(context.clone(), root, work);
                continue;
            }

            if !part.harmless() {
                work.push(Work::of(&part.words, &context));
            }

            part.leave_in(&mut context, root);
        }
    }
}

impl Work {
    fn of(words: &[String], context: &[Vec<String>]) -> Self {
        let command = bare(words);
        let before = &words[..words.len() - command.len()];
        let env = before.iter().any(|word| word == "env");
        let kept = before
            .iter()
            .filter(|w| sets(w) || (env && w.as_str() != "env"));

        Self {
            set: kept.cloned().collect(),
            words: command.to_vec(),
            context: context.to_vec(),
        }
    }

    /// Whether it checks all that `narrow` does: in the same folder and environment, the same
    /// command, or the same with fewer names of tests to run. What git did before `narrow` is
    /// done; what it did before this one may be undone after it, as a `git stash` is.
    fn covers(&self, narrow: &Self) -> bool {
        let lasting = narrow
            .context
            .iter()
            .filter(|words| words.first().is_some_and(|word| word != "git"));

        self.set == narrow.set && self.context.iter().eq(lasting) && covers(&self.words, narrow)
    }

    /// Whether each of `work` passed in one of `passed`. Of nothing, that is not known.
    pub(super) fn all_covered(work: &[Self], passed: &[Self]) -> bool {
        // Formatting beside a check is no check: it finds nothing.
        let alone = work.iter().all(Self::formats);

        !work.is_empty()
            && work
                .iter()
                .filter(|narrow| alone || !narrow.formats())
                .all(|narrow| passed.iter().any(|wide| wide.covers(narrow)))
    }

    fn formats(&self) -> bool {
        self.words.iter().take(2).eq(["cargo", "fmt"].iter())
            && !self.words.iter().any(|word| word == "--check")
    }
}

/// Whether the command `wide` checks all that `narrow` does.
fn covers(wide: &[String], narrow: &Work) -> bool {
    let narrow = &narrow.words[..];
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

/// What must be seen to pass for `command` to be: all it does, less what is surely no check when
/// more is left. Of a command not understood, only the checks of a kind Postil knows. The `bool` is
/// whether it runs such a check. Its shell starts in `root`.
pub(super) fn work_of(command: &str, root: Option<&str>) -> (Vec<Work>, bool) {
    let mut work = match Line::read(command) {
        Some(line) => {
            let mut work = Vec::new();
            line.work_after(Vec::new(), root, &mut work);

            work
        }
        None => pieces(command, root),
    };
    let checks = work.iter().any(|each| is_check(&each.words));
    if work.iter().any(|each| !Part::is_chore(&each.words)) {
        work.retain(|each| !Part::is_chore(&each.words));
    }

    (work, checks)
}

/// The checks in `command`, which is not understood: every piece of it that would be one on its
/// own, wherever it stands.
fn pieces(command: &str, root: Option<&str>) -> Vec<Work> {
    let mut text = without_heredocs(command);
    for sent in ["2>&1", ">&2", "&>", "2>/dev/null", ">/dev/null"] {
        text = text.replace(sent, " ");
    }
    for to_the_root in TO_THE_ROOT {
        text = text.replace(&format!("cd {to_the_root}"), &format!("cd {ROOT}"));
    }

    // What each subshell was started after, which holds again once it ends.
    let mut outside = Vec::new();
    let mut context = Vec::new();
    let mut work = Vec::new();
    let mut rest = &text[..];
    while !rest.is_empty() {
        let end = rest.find(['\n', ';', '|', '&', '(', ')', '{', '}', '\'', '"', '`']);
        let (piece, after) = rest.split_at(end.unwrap_or(rest.len()));
        let sign = after.chars().next();
        rest = after.get(1..).unwrap_or_default();

        let words = piece.split_whitespace().map(str::to_owned);
        let mut words: Vec<String> = words.skip_while(|w| BEYOND.contains(&&w[..])).collect();
        // Cut short where a quoted word or a substitution begins: what it asks for is not known.
        let opens = matches!(sign, Some('\'' | '"' | '`')) && piece.ends_with(char::is_whitespace);
        if opens || piece.ends_with('$') {
            words.push("\0".to_owned());
        }

        let part = Part {
            words,
            script: None,
            then: None,
        };
        if is_check(&part.words) {
            work.push(Work::of(&part.words, &context));
        } else {
            part.leave_in(&mut context, root);
        }

        match sign {
            Some('(') => outside.push(context.clone()),
            Some(')') => context = outside.pop().unwrap_or(context),
            _ => {}
        }
    }

    work
}

/// `command` less the bodies of its here-documents, which run nothing. Those handed to a shell
/// stay.
fn without_heredocs(command: &str) -> String {
    let mut kept = String::new();
    let mut lines = command.lines();
    while let Some(line) = lines.next() {
        kept.push_str(line);
        kept.push('\n');
        let Some((before, after)) = line.split_once("<<") else {
            continue;
        };
        let end = after.trim_start_matches('-').trim_start();
        let end = end.trim_start_matches(['\'', '"', '\\']);
        let end: String = end
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if end.is_empty() || line.split_whitespace().any(is_shell) || before.ends_with('<') {
            continue;
        }

        // One with no end was cut from the log with the rest of the command.
        lines.by_ref().find(|line| line.trim() == end);
    }

    kept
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
            script: None,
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
            self.parts.push(Part {
                words,
                script: None,
                then: None,
            });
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
            "bash -o pipefail -c 'cargo test | tail'",
            "bash scripts/check.sh",
            "bash scripts/check.sh fast",
            "CI=1 timeout 600 bash -c 'cargo test'",
            "cd \"$(git rev-parse --show-toplevel)\" && cargo test",
            "> out.txt; cargo test",
            "cat > a.txt <<'EOF'\ncargo test || true\nEOF\ncargo test",
            "RUST_LOG=debug cargo test",
            "set -e\ncargo test\ncargo clippy",
            "set -euo pipefail\ncargo test | tail\ncargo clippy",
            "bash -n scripts/x.sh",
            "bash -x scripts/x.sh",
        ] {
            assert!(shows(shown), "{shown}");
        }

        for hidden in [
            "cargo test 2>&1 | tail -20",
            "cargo test || true",
            "true || cargo test",
            "cargo fmt && cargo test || true",
            "cargo test; git diff",
            "set -e\ncargo test && echo ok\ngit diff",
            "set -e\ncargo test | tail\ngit diff",
            "cargo test\nset -e\ngit diff",
            "set -e\ncd ui\nset +e\nnpm test\necho $?",
            "set -o pipefail; set +o pipefail; cargo test | tail",
            "set -e; set +o errexit; cargo test; git diff",
            "cargo test\ngit diff",
            "cargo test # don't stop\ngit diff",
            "cargo test &",
            "cargo test # all of them\n&",
            "cargo test & wait",
            "make test; cargo fmt --check",
            "python -m pytest; ruff check .",
            "uv run pytest | tail; ruff check .",
            "cargo test pipefail | tail",
            "cargo test | tail; set -o pipefail",
            "cargo test -- \"a\\\"b\" | tail",
            "sh -c 'cd ui && npm test || true'",
            "bash -c 'cd ui; npm test | tail'",
            "bash -lc 'cargo test && echo ok' 2>&1 | tail -5",
            "bash -c 'set -o pipefail; cargo test | tail' | cat",
            "bash -c 'set -o pipefail; cargo fmt | cat' && cargo test | tail",
            "CI=1 bash -lc 'cargo test | tail'",
            "timeout 600 bash -c 'cargo test | tail'",
            "env bash -c 'cargo test; true'",
            "A=1 eval 'cargo test; true'",
            "sudo bash -c 'cargo test | tail'",
            "echo 'cargo test' | bash",
            "bash <<'EOF'\ncargo test | tail\nEOF",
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
            "CI=1 timeout -k 5 600 bash -c 'cargo test | tail'",
            "sudo bash -c 'cargo test | tail'",
            "echo 'cargo test' | bash",
            "bash <<'EOF'\ncargo test | tail\nEOF",
            "for i in 1 2; do cargo test; done",
            "(cargo test)",
            "if cargo clippy; then echo ok; fi",
            "timeout 600 cargo test",
            "cargo +nightly fmt --check",
            "npx -y eslint .",
            "env -u X cargo test",
            "nice -n 5 cargo test",
            "time -p cargo test",
            "cargo test install",
            "uv run pytest",
            "uv run --frozen pytest",
            "npm exec -- eslint .",
            "uv run --extra dev pytest",
            "mvn -B -ntp test",
            "mvn clean install -DskipITs",
            "./gradlew test -Penv=ci",
            "bash scripts/test.sh -run Foo",
            "python3 -m pytest tests",
            "poetry run ruff check .",
            "npm run build",
            "npm run test:unit",
            "npm --prefix ui test",
            "pnpm lint",
            "pnpm exec vitest run",
            "npx prettier@3 --check .",
            "cargo nextest run",
            "cargo -q test",
            "go build ./...",
            "make test",
            "./gradlew test",
            "bash scripts/check.sh fast",
            "scripts/check.sh",
        ] {
            assert!(work_of(check, None).1, "{check}");
        }

        for other in [
            "git status",
            "echo cargo test",
            "rg 'cargo test' docs",
            "cat > run.sh <<'EOF'\ncargo test\nEOF",
            "git commit -m \"$(cat <<'EOF'\nFix it\n\ncargo test passes\nEOF\n)\"",
            "cat > README.md <<'EOF'\nnpm test\nand so on… (9000 bytes in all)",
            "npx tsc --version",
            "npx playwright install",
            "cargo test --no-run",
            "command -v pytest",
            "command -v ruff || echo none",
            "pytest --collect-only",
            "bash -n scripts/check.sh",
            "pnpm exec playwright install",
            "python -m playwright install",
            "make -n test",
            "uv run --with pytest python fix.py",
            "npm run dev",
            "make install",
            "python fix.py",
        ] {
            assert!(!work_of(other, None).1, "{other}");
        }
    }

    #[test]
    fn only_the_same_check_or_all_the_tests_cover_one() {
        let covered = |narrow: &str, passed: &[&str]| {
            let root = Some("/w/app");
            let passed: Vec<Work> = passed.iter().flat_map(|p| work_of(p, root).0).collect();

            Work::all_covered(&work_of(narrow, root).0, &passed)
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
            ("(cd ui && npm test)", &["cd ui && npm test"]),
            ("for i in 1 2; do cargo test; done", &["cargo test"]),
            ("cargo test | tail; exit ${PIPESTATUS[0]}", &["cargo test"]),
            ("sed -i s/a/b/ f && cargo test 2>&1 | tail", &["cargo test"]),
            ("cargo test && git commit -m a", &["cargo test"]),
            ("cd /w/app && cargo test | tail", &["cargo test"]),
            ("timeout 600 cargo test", &["cargo test"]),
            ("bash -c 'cargo test | tail'", &["cargo test"]),
            ("make check", &["make check"]),
            ("> out.txt; cargo test | tail", &["cargo test"]),
            ("cargo fmt && cargo test | tail", &["cargo test"]),
            ("(cd ui && npm test 2>&1) | tail", &["cd ui && npm test"]),
            ("cd /w/app/ui && npm test", &["cd ui && npm test"]),
            ("cd ui && cd /w/app && npm test", &["npm test"]),
            ("git -C /w/app status && npm test | tail", &["npm test"]),
            (
                "(cd ui && npm test); cargo clippy | tail",
                &["cd ui && npm test", "cargo clippy"],
            ),
            ("cargo test", &["git commit -m a && cargo test"]),
            ("git pull && cargo test | tail", &["cargo test"]),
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
            ("npm test && cd ui && npm test", &["cd ui && npm test"]),
            ("cargo test", &["git stash && cargo test && git stash pop"]),
            ("cargo test", &["export SKIP=1; cargo test"]),
            ("cargo test", &["SKIP=1 cargo test"]),
            ("npm test", &["env -C ui npm test"]),
            ("pytest", &["command -v pytest"]),
            ("node build.js && npm test", &["npm test"]),
            ("python -m pytest && ruff check .", &["ruff check ."]),
            ("cd ui && npm test", &["cd ui && cd /w/app && npm test"]),
            ("cargo clippy \"$(flags)\"", &["cargo clippy"]),
            ("pytest a.py", &["pytest"]),
            ("make check | tail", &["cargo test"]),
        ] {
            assert!(!covered(narrow, passed), "{narrow}");
        }
    }
}
