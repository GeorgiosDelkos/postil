//! Syntax colors: a file's text becomes lines of styled tokens.
//!
//! # Invariant
//!
//! Tokens never drop or reorder text. Joining the tokens of each line, and the lines with
//! `\n`, gives back the input with line endings normalized to `\n` and one trailing newline
//! removed. The page relies on this: line `n` of the result is line `n` of the file.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent};
use tree_sitter_tags::TagsConfiguration;

use crate::error::{Error, Result};
use crate::sync::lock;

mod yaml;

thread_local! {
    /// One tree-sitter highlighter per worker thread, reused across file opens so the C parser
    /// and query cursor are not allocated and freed on every request.
    static HIGHLIGHTER: RefCell<tree_sitter_highlight::Highlighter> =
        RefCell::new(tree_sitter_highlight::Highlighter::new());
}

/// The largest text [`Highlighter::lines`] colors, in bytes: 2 MB, the owner's choice
/// (2026-11-23). A larger file comes back as plain lines: tree-sitter parses the whole text
/// before the first color, and the file is not worth seconds of a busy request thread. The
/// definitions index (`definitions.rs`) skips larger files for the same reason.
pub(crate) const MAX_HIGHLIGHTED: usize = 2_000_000;

/// How long coloring a file may take before it gives up and the file comes back as plain
/// lines. A grammar with a locals query (JavaScript, TypeScript) resolves each name against
/// every definition in scope, which grows with the square of a minified file's names: 6.7 s
/// was measured on a 2 MB file with 20,000 names in one scope. Arbitrary above the second a
/// large ordinary file takes.
const HIGHLIGHT_BUDGET: Duration = Duration::from_millis(1500);

/// How many highlight events pass between two looks at the clock. Few: with a locals query
/// one event can scan every definition in scope, so 4,096 of them could run far past the
/// budget, and a look at the clock costs tens of nanoseconds. The clock alone does not bound
/// the time: the highlighter resolves names, and passes over captures with no color, without
/// any event between them (a file of 20,000 names added together gives none until its end).
/// So a watchdog also sets the highlighter's cancellation flag at the budget, which it reads
/// every 100 of its own steps and during the parse ([`Cancel`]).
const EVENTS_PER_CHECK: u32 = 256;

/// A deadline, and the number that tells it from another at the same instant.
type Deadline = (Instant, u64);

/// The cancellation flags to set, each at its deadline, soonest first.
#[derive(Default)]
struct Armed {
    flags: BTreeMap<Deadline, Arc<AtomicUsize>>,
    next_id: u64,
}

/// Single shared background watchdog thread that arms cancellation flags for tree-sitter
/// highlighting and symbol parsing without spawning an OS thread per file.
#[derive(Default)]
struct Watchdog {
    armed: Mutex<Armed>,
    /// Signalled when a deadline sooner than every other is added.
    sooner: Condvar,
}

impl Watchdog {
    fn shared() -> &'static Self {
        static WATCHDOG: OnceLock<Arc<Watchdog>> = OnceLock::new();
        WATCHDOG.get_or_init(|| {
            let watchdog = Arc::new(Self::default());
            let worker = Arc::clone(&watchdog);
            drop(
                std::thread::Builder::new()
                    .name("ts-budget-watchdog".to_owned())
                    .spawn(move || worker.watch()),
            );

            watchdog
        })
    }

    /// The thread's loop: sets each flag still armed at its deadline.
    fn watch(&self) {
        let mut armed = lock(&self.armed);
        loop {
            let Some(next) = armed.flags.first_entry() else {
                armed = self
                    .sooner
                    .wait(armed)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };

            let left = next.key().0.saturating_duration_since(Instant::now());
            if left.is_zero() {
                next.remove().store(1, Ordering::Relaxed);
            } else {
                armed = self
                    .sooner
                    .wait_timeout(armed, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }
    }
}

/// Sets a tree-sitter cancellation flag once `budget` has passed via the shared [`Watchdog`]
/// thread, unless dropped first.
pub(crate) struct Cancel {
    deadline: Deadline,
    flag: Arc<AtomicUsize>,
}

impl Cancel {
    pub(crate) fn after(budget: Duration) -> Self {
        let watchdog = Watchdog::shared();
        let flag = Arc::new(AtomicUsize::new(0));
        let mut armed = lock(&watchdog.armed);
        let deadline = (Instant::now() + budget, armed.next_id);
        armed.next_id += 1;
        armed.flags.insert(deadline, Arc::clone(&flag));
        if armed.flags.first_key_value().map(|(first, _)| first) == Some(&deadline) {
            watchdog.sooner.notify_one();
        }

        Self { deadline, flag }
    }

    pub(crate) fn flag(&self) -> &AtomicUsize {
        &self.flag
    }
}

impl Drop for Cancel {
    fn drop(&mut self) {
        lock(&Watchdog::shared().armed).flags.remove(&self.deadline);
    }
}

/// A run of text and the CSS class the page gives it. The class is empty for plain text.
pub(crate) type Token<'a> = (&'static str, &'a str);

/// Capture names from the grammars' highlight queries, each with the CSS class of
/// `ui/app.css` that colors it. A capture such as `function.method` matches its longest
/// listed prefix, here `function`. Captures not listed stay plain.
const STYLES: &[(&str, &str)] = &[
    ("attribute", "at"),
    ("comment", "m"),
    ("constant", "o"),
    ("constructor", "t"),
    ("escape", "o"),
    ("function", "f"),
    ("function.macro", "mc"),
    ("keyword", "k"),
    ("label", "lt"),
    ("number", "nu"),
    ("punctuation", "p"),
    ("string", "s"),
    ("tag", "k"),
    ("type", "t"),
    ("variable.builtin", "k"),
    ("variable.parameter", "pa"),
];

/// One language: the file extensions it claims and how to build its highlighter.
struct Grammar {
    /// Without the dot. Matched ignoring ASCII case.
    extensions: &'static [&'static str],
    /// What a fenced code block calls the language besides those extensions (`rust`).
    /// Lower case.
    names: &'static [&'static str],
    build: fn() -> HighlightConfiguration,
    /// Its definitions query, for jump to definition; `None` for a grammar crate that ships
    /// no `tags.scm`.
    tags: Option<fn() -> TagsConfiguration>,
}

/// Builds a row's highlighter from its language, its name, and its highlights and locals
/// queries, each a list to join. No row has an injections query: `Highlighter::lines` does not
/// run injections. A macro, as the language's type is `tree-sitter`'s, which this crate need
/// not depend on directly.
macro_rules! highlights {
    ($language:expr, $name:literal, [$($highlights:expr),+], [$($locals:expr),*]) => {
        || {
            configured(HighlightConfiguration::new(
                $language.into(),
                $name,
                &[$($highlights),+].concat(),
                "",
                &<[&str]>::concat(&[$($locals),*]),
            ))
        }
    };
}

/// Builds a row's definitions query, a list to join.
macro_rules! tags {
    ($language:expr, [$($tags:expr),+]) => {
        || {
            tags(TagsConfiguration::new(
                $language.into(),
                &[$($tags),+].concat(),
                "",
            ))
        }
    };
}

/// The most columns a Python line may start at for its text to be parsed.
///
/// The scanner of `tree-sitter-python` (0.25.0) writes the columns of the blocks a string is in
/// to a buffer that holds 383 of them at the least, and tree-sitter aborts the process past that:
/// a file of anyone's must not get there. Each block starts further right than the one around
/// it, so a text that stays within this many columns cannot.
const MAX_PYTHON_COLUMN: usize = 256;

/// Whether `text` starts a Python line past [`MAX_PYTHON_COLUMN`]. Counts as the scanner does,
/// or more: a tab is 8 columns, a line goes on after a backslash, and blanks after code count
/// as those that start a line.
fn is_too_deep_python(text: &str) -> bool {
    let mut column = 0;
    let mut is_continued = false;
    for byte in text.bytes() {
        match byte {
            b' ' => column += 1,
            b'\t' => column += 8,
            b'\n' if !is_continued => column = 0,
            b'\n' | b'\r' | 0x0c | b'\\' => {}
            _ => column = 0,
        }
        if column > MAX_PYTHON_COLUMN {
            return true;
        }

        is_continued = byte == b'\\' || (is_continued && byte == b'\r');
    }

    false
}

/// The languages the app colors. Adding one is a grammar crate in `Cargo.toml` and a row
/// here, once its `scanner.c` is read: what it keeps between tokens must fit in 1024 bytes
/// whatever the text, or tree-sitter aborts the process. The TypeScript queries, its `tags.scm`
/// too, only add to the JavaScript ones, so those rows list both.
/// The grammar's own query calls a Rust number a built-in constant, as it does `true`: this
/// tells the number from it, as the other languages' queries do.
const RUST_NUMBERS: &str = "\n[(integer_literal) (float_literal)] @number\n";

/// The Rust names that are bound, and where they are used: the grammar crate has no such query, and
/// without one only a parameter's declaration has its colour, not its uses as in JavaScript.
///
/// A name bound anew hides the parameter of that name. Where a pattern takes a value apart into the
/// name it had (`if let Some(near) = near`), the value itself is plain: a query cannot tell it from
/// what comes after. Nor is it told from the name in the `else` of such an `if`.
///
/// A path's name (`near::f`), a macro's, a label's and a lifetime's are never a parameter's: each
/// is a scope of its own that sees none around it.
const RUST_LOCALS: &str = "
[
  (function_item) (function_signature_item) (closure_expression) (block) (match_arm)
  (for_expression) (if_expression) (while_expression) (function_type)
] @local.scope

(parameter pattern: (identifier) @local.definition)
(closure_parameters (identifier) @local.definition)
(let_declaration
  pattern: (identifier) @local.definition value: (_) @local.definition-value)
(let_declaration pattern: (identifier) @local.definition !value)
(for_expression pattern: (identifier) @local.definition)
(match_pattern . (identifier) @local.definition)
(field_pattern name: (shorthand_field_identifier) @local.definition)
(field_pattern pattern: (identifier) @local.definition)
[
  (captured_pattern . (identifier) @local.definition)
  (mut_pattern (identifier) @local.definition)
  (or_pattern (identifier) @local.definition)
  (ref_pattern (identifier) @local.definition)
  (reference_pattern (identifier) @local.definition)
  (slice_pattern (identifier) @local.definition)
  (tuple_pattern (identifier) @local.definition)
  (tuple_struct_pattern type: (_) (identifier) @local.definition)
]

([
  (scoped_identifier) (scoped_type_identifier) (lifetime) (label)
] @local.scope (#set! local.scope-inherits false))
((macro_invocation macro: (identifier) @local.scope)
  (#set! local.scope-inherits false))
(identifier) @local.reference
";

/// Every Rust name, first, so that the crate's own patterns win: a use of a parameter is coloured
/// only where some pattern captures the name.
const RUST_NAMES: &str = "(identifier) @variable\n";

/// The Rust parameters the crate's query leaves out: a closure's, and those taken apart, one level
/// deep.
const RUST_PARAMETERS: &str = "
(closure_parameters (identifier) @variable.parameter)
(closure_parameters [
  (reference_pattern (identifier) @variable.parameter)
  (tuple_pattern (identifier) @variable.parameter)
  (tuple_struct_pattern type: (_) (identifier) @variable.parameter)
  (struct_pattern
    (field_pattern name: (shorthand_field_identifier) @variable.parameter))
])
(parameter pattern: [
  (reference_pattern (identifier) @variable.parameter)
  (tuple_pattern (identifier) @variable.parameter)
  (tuple_struct_pattern type: (_) (identifier) @variable.parameter)
  (struct_pattern
    (field_pattern name: (shorthand_field_identifier) @variable.parameter))
])
";

/// The parameters of a JavaScript function, those it takes apart one level deep too. The grammar
/// crate has a query for them, `highlights-params.scm`, but does not export it.
const JS_PARAMETERS: &str = "
(arrow_function parameter: (identifier) @variable.parameter)
(formal_parameters [
  (identifier) @variable.parameter
  (assignment_pattern left: (identifier) @variable.parameter)
  (rest_pattern (identifier) @variable.parameter)
  (array_pattern (identifier) @variable.parameter)
  (object_pattern [
    (shorthand_property_identifier_pattern) @variable.parameter
    (object_assignment_pattern
      left: (shorthand_property_identifier_pattern) @variable.parameter)
    (pair_pattern value: (identifier) @variable.parameter)
    (rest_pattern (identifier) @variable.parameter)
  ])
])
";

/// As [`JS_PARAMETERS`], for the forms the TypeScript query leaves out: its grammar has each
/// parameter in a node with its type.
const TS_PARAMETERS: &str = "
(arrow_function parameter: (identifier) @variable.parameter)
(required_parameter pattern: [
  (rest_pattern (identifier) @variable.parameter)
  (array_pattern (identifier) @variable.parameter)
  (object_pattern [
    (shorthand_property_identifier_pattern) @variable.parameter
    (object_assignment_pattern
      left: (shorthand_property_identifier_pattern) @variable.parameter)
    (pair_pattern value: (identifier) @variable.parameter)
    (rest_pattern (identifier) @variable.parameter)
  ])
])
";

/// A name alone in braces (`f({ a })`), first, as [`RUST_NAMES`]: the JavaScript query captures
/// only the constants among them.
const JS_NAMES: &str = "(shorthand_property_identifier) @variable\n";

/// What the JavaScript locals query leaves out: a name alone in braces, bound (`{ a } = b`) and
/// used (`f({ a })`), the rest of the arguments, an arrow function's bare parameter, and the
/// generators.
const JS_LOCALS: &str = "
[(generator_function) (generator_function_declaration)] @local.scope
(arrow_function parameter: (identifier) @local.definition)
(rest_pattern (identifier) @local.definition)
(shorthand_property_identifier_pattern) @local.definition
(shorthand_property_identifier) @local.reference
";

/// A JSX tag in lower case is an element's (`<label>`), never a parameter's of that name.
const JSX_LOCALS: &str = "
([
  (jsx_opening_element name: (identifier) @local.scope)
  (jsx_closing_element name: (identifier) @local.scope)
  (jsx_self_closing_element name: (identifier) @local.scope)
] (#match? @local.scope \"^[a-z]\") (#set! local.scope-inherits false))
";

/// The TypeScript nodes that have parameters and no body: without a scope of their own these would
/// be parameters of what is around them.
const TS_LOCALS: &str = "
[
  (function_type) (constructor_type) (function_signature) (method_signature)
  (abstract_method_signature) (call_signature) (construct_signature)
] @local.scope
";

const GRAMMARS: &[Grammar] = &[
    Grammar {
        extensions: &["rs"],
        names: &["rust"],
        build: highlights!(
            tree_sitter_rust::LANGUAGE,
            "rust",
            [
                RUST_NAMES,
                tree_sitter_rust::HIGHLIGHTS_QUERY,
                RUST_NUMBERS,
                RUST_PARAMETERS
            ],
            [RUST_LOCALS]
        ),
        tags: Some(tags!(
            tree_sitter_rust::LANGUAGE,
            [tree_sitter_rust::TAGS_QUERY]
        )),
    },
    Grammar {
        extensions: &["js", "mjs", "cjs", "jsx"],
        names: &["javascript", "node"],
        build: highlights!(
            tree_sitter_javascript::LANGUAGE,
            "javascript",
            [
                JS_NAMES,
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                JS_PARAMETERS
            ],
            [JSX_LOCALS, tree_sitter_javascript::LOCALS_QUERY, JS_LOCALS]
        ),
        tags: Some(tags!(
            tree_sitter_javascript::LANGUAGE,
            [tree_sitter_javascript::TAGS_QUERY]
        )),
    },
    Grammar {
        extensions: &["ts", "mts", "cts"],
        names: &["typescript"],
        build: highlights!(
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            "typescript",
            [
                JS_NAMES,
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
                TS_PARAMETERS
            ],
            [
                tree_sitter_javascript::LOCALS_QUERY,
                JS_LOCALS,
                tree_sitter_typescript::LOCALS_QUERY,
                TS_LOCALS
            ]
        ),
        tags: Some(tags!(
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            [
                tree_sitter_javascript::TAGS_QUERY,
                tree_sitter_typescript::TAGS_QUERY
            ]
        )),
    },
    Grammar {
        extensions: &["tsx"],
        names: &[],
        build: highlights!(
            tree_sitter_typescript::LANGUAGE_TSX,
            "tsx",
            [
                JS_NAMES,
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
                TS_PARAMETERS
            ],
            [
                JSX_LOCALS,
                tree_sitter_javascript::LOCALS_QUERY,
                JS_LOCALS,
                tree_sitter_typescript::LOCALS_QUERY,
                TS_LOCALS
            ]
        ),
        tags: Some(tags!(
            tree_sitter_typescript::LANGUAGE_TSX,
            [
                tree_sitter_javascript::TAGS_QUERY,
                tree_sitter_typescript::TAGS_QUERY
            ]
        )),
    },
    Grammar {
        extensions: &["py"],
        names: &["python", "python3"],
        build: highlights!(
            tree_sitter_python::LANGUAGE,
            "python",
            [tree_sitter_python::HIGHLIGHTS_QUERY],
            []
        ),
        tags: Some(tags!(
            tree_sitter_python::LANGUAGE,
            [tree_sitter_python::TAGS_QUERY]
        )),
    },
    Grammar {
        extensions: &["go"],
        names: &["golang"],
        build: highlights!(
            tree_sitter_go::LANGUAGE,
            "go",
            [tree_sitter_go::HIGHLIGHTS_QUERY],
            []
        ),
        tags: Some(tags!(
            tree_sitter_go::LANGUAGE,
            [tree_sitter_go::TAGS_QUERY]
        )),
    },
    Grammar {
        extensions: &["json"],
        names: &["jsonc", "json5"],
        build: highlights!(
            tree_sitter_json::LANGUAGE,
            "json",
            [tree_sitter_json::HIGHLIGHTS_QUERY],
            []
        ),
        tags: None,
    },
    Grammar {
        extensions: &["toml"],
        names: &[],
        build: highlights!(
            tree_sitter_toml_ng::LANGUAGE,
            "toml",
            [tree_sitter_toml_ng::HIGHLIGHTS_QUERY],
            []
        ),
        tags: None,
    },
    Grammar {
        extensions: &["sh", "bash", "zsh"],
        names: &["shell", "console"],
        build: highlights!(
            tree_sitter_bash::LANGUAGE,
            "bash",
            [tree_sitter_bash::HIGHLIGHT_QUERY],
            []
        ),
        tags: None,
    },
];

/// What names YAML, as an extension and in a fence: [`yaml`] colors it, and no grammar.
const YAML_NAMES: [&str; 2] = ["yml", "yaml"];

/// Lock files that are TOML, which their extension does not say: other `.lock` files are not.
const TOML_LOCK_FILES: [&str; 3] = ["Cargo.lock", "poetry.lock", "uv.lock"];

/// Finishes a row's tags configuration, built from its grammar's `tags.scm` and no locals
/// query.
///
/// JavaScript ships a locals query, and it is left out on purpose. `tree-sitter-tags` uses
/// the locals only for a pattern with an `(#is-not? local)` predicate, to drop a reference to
/// a local name; no `tags.scm` of these grammars has one, and the index keeps no references.
/// The query would only add a pass over every file.
fn tags(
    configuration: std::result::Result<TagsConfiguration, tree_sitter_tags::Error>,
) -> TagsConfiguration {
    configuration.expect(
        "every tags query of GRAMMARS compiles: the test \
         `every_tags_query_compiles_and_names_known_kinds` builds each",
    )
}

/// Process-wide cache of compiled tags configurations, one slot per row of [`GRAMMARS`], so
/// switching projects never recompiles tree-sitter tags queries.
static TAGS_CONFIGURATIONS: OnceLock<Vec<OnceLock<TagsConfiguration>>> = OnceLock::new();

/// A grammar that has a tags query, by its row in [`GRAMMARS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TagsGrammar(usize);

impl TagsGrammar {
    /// Returns its cached tags configuration, compiling the query once per process.
    pub(crate) fn configuration(self) -> &'static TagsConfiguration {
        let slots =
            TAGS_CONFIGURATIONS.get_or_init(|| GRAMMARS.iter().map(|_| OnceLock::new()).collect());
        slots[self.0].get_or_init(|| {
            let build = GRAMMARS[self.0]
                .tags
                .expect("a TagsGrammar is made only by tags_grammar, for a row with a tags query");
            build()
        })
    }

    /// Whether `source` may be parsed with it ([`is_safe_to_parse`]).
    pub(crate) fn is_safe_for(self, source: &str) -> bool {
        is_safe_to_parse(self.0, source)
    }
}

/// Whether the parser of row `row` of [`GRAMMARS`] cannot abort the process on `text`.
fn is_safe_to_parse(row: usize, text: &str) -> bool {
    !GRAMMARS[row].extensions.contains(&"py") || !is_too_deep_python(text)
}

/// The grammar whose tags query reads `path`, by its extension; `None` for a language
/// without one.
pub(crate) fn tags_grammar(path: &str) -> Option<TagsGrammar> {
    let row = grammar_row(path)?;
    GRAMMARS[row].tags.map(|_| TagsGrammar(row))
}

/// The row of [`GRAMMARS`] that claims `path`'s extension, or its name ([`TOML_LOCK_FILES`]).
fn grammar_row(path: &str) -> Option<usize> {
    let path = Path::new(path);
    let name = path.file_name()?.to_str()?;
    let extension = if TOML_LOCK_FILES.contains(&name) {
        "toml"
    } else {
        path.extension()?.to_str()?
    };

    GRAMMARS.iter().position(|grammar| {
        grammar
            .extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
    })
}

/// The row of [`GRAMMARS`] for the language a fenced code block names: one of its names or
/// of its extensions, ignoring ASCII case.
fn language_row(language: &str) -> Option<usize> {
    GRAMMARS.iter().position(|grammar| {
        grammar
            .names
            .iter()
            .chain(grammar.extensions)
            .any(|known| known.eq_ignore_ascii_case(language))
    })
}

/// Finishes a grammar's configuration: its captures are mapped onto [`STYLES`].
///
/// Generic over the error only so this crate need not depend on `tree-sitter` directly to
/// name its `QueryError`; there is one error type.
fn configured<E: std::fmt::Debug>(
    configuration: std::result::Result<HighlightConfiguration, E>,
) -> HighlightConfiguration {
    let mut configuration = configuration.expect(
        "every row of GRAMMARS builds: the test \
             `every_grammar_colors_its_language_and_keeps_the_text` opens a file of each",
    );

    let names: Vec<&str> = STYLES.iter().map(|(name, _)| *name).collect();
    configuration.configure(&names);

    configuration
}

/// Highlights source files.
///
/// Compiling a grammar's queries takes milliseconds, so each one is built the first time a
/// file of its language is opened, and kept. Starting the app pays for none of them.
pub(crate) struct Highlighter {
    /// One slot per row of [`GRAMMARS`], in the same order.
    configurations: Vec<OnceLock<HighlightConfiguration>>,
}

impl Highlighter {
    pub(crate) fn new() -> Self {
        Self {
            configurations: GRAMMARS.iter().map(|_| OnceLock::new()).collect(),
        }
    }

    /// The configuration of row `index` of [`GRAMMARS`], compiled on first use.
    fn configuration(&self, index: usize) -> &HighlightConfiguration {
        self.configurations[index].get_or_init(GRAMMARS[index].build)
    }

    /// Splits `text` into lines of tokens. `path` picks the grammar by extension; a file with
    /// no known grammar, over [`MAX_HIGHLIGHTED`] bytes, or that takes longer than
    /// [`HIGHLIGHT_BUDGET`] to color, comes back as plain lines.
    ///
    /// # Errors
    ///
    /// [`Error::Highlight`], naming `path`, when tree-sitter fails on the text.
    pub(crate) fn lines<'a>(&self, path: &str, text: &'a str) -> Result<HighlightedLines<'a>> {
        self.lines_within(path, text, HIGHLIGHT_BUDGET)
    }

    /// [`Self::lines`] for a fenced code block of an agent's text, whose fence names its
    /// `language` (`rust`, `ts`): the grammar is picked by that name. One no grammar has
    /// comes back as plain lines.
    ///
    /// # Errors
    ///
    /// [`Error::Highlight`], naming `language`, when tree-sitter fails on the text.
    pub(crate) fn block<'a>(&self, language: &str, text: &'a str) -> Result<HighlightedLines<'a>> {
        if is_yaml(language) {
            return Ok(yaml_lines(text));
        }

        self.lines_of(language_row(language), language, text, HIGHLIGHT_BUDGET)
    }

    /// [`Self::lines`], giving up on color after `budget`.
    fn lines_within<'a>(
        &self,
        path: &str,
        text: &'a str,
        budget: Duration,
    ) -> Result<HighlightedLines<'a>> {
        let extension = Path::new(path).extension().and_then(|ext| ext.to_str());
        if extension.is_some_and(is_yaml) {
            return Ok(yaml_lines(text));
        }

        self.lines_of(grammar_row(path), path, text, budget)
    }

    /// `text` as lines of tokens, colored by row `row` of [`GRAMMARS`] when there is one.
    /// `path` names the text in an error.
    fn lines_of<'a>(
        &self,
        row: Option<usize>,
        path: &str,
        text: &'a str,
        budget: Duration,
    ) -> Result<HighlightedLines<'a>> {
        // Check size before compiling the grammar's highlight query.
        let grammar = row
            .filter(|&row| text.len() <= MAX_HIGHLIGHTED && is_safe_to_parse(row, text))
            .map(|index| self.configuration(index));
        let mut lines = Lines::new(text, grammar.is_some());
        let colored = match grammar {
            Some(configuration) => color(configuration, text, budget, &mut lines),
            // Plain lines, as for a text that took too long.
            None => Err(tree_sitter_highlight::Error::Cancelled),
        };
        match colored {
            Ok(()) => {}
            Err(tree_sitter_highlight::Error::Cancelled) => {
                lines = Lines::new(text, false);
                lines.push("", 0..text.len());
            }
            Err(source) => {
                return Err(Error::Highlight {
                    path: path.to_owned(),
                    source,
                });
            }
        }

        Ok(lines.finish())
    }
}

fn is_yaml(name: &str) -> bool {
    YAML_NAMES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(name))
}

/// `text`, which is YAML, as lines of tokens; plain ones over [`MAX_HIGHLIGHTED`] bytes.
fn yaml_lines(text: &str) -> HighlightedLines<'_> {
    let is_colored = text.len() <= MAX_HIGHLIGHTED;
    let mut lines = Lines::new(text, is_colored);
    if is_colored {
        yaml::color(text, |class, range| lines.push(class, range));
    } else {
        lines.push("", 0..text.len());
    }

    lines.finish()
}

/// Colors `text` into `lines`.
///
/// # Errors
///
/// `Cancelled` when it takes longer than `budget`, and tree-sitter's own error. `lines` then
/// holds a part of the text.
fn color<'a>(
    configuration: &HighlightConfiguration,
    text: &'a str,
    budget: Duration,
    lines: &mut Lines<'a>,
) -> std::result::Result<(), tree_sitter_highlight::Error> {
    const WATCHDOG_MIN_BYTES: usize = 32 * 1024;

    // The budget counts the parse, which `highlight` does whole before it returns. Small inputs
    // do without the watchdog (unless the budget is very tight, as in tests): the per-event
    // clock check still bounds pathological inputs.
    let started = Instant::now();
    let cancel = (text.len() >= WATCHDOG_MIN_BYTES || budget < Duration::from_millis(50))
        .then(|| Cancel::after(budget));

    HIGHLIGHTER.with_borrow_mut(|highlighter| {
        let events = highlighter.highlight(
            configuration,
            text.as_bytes(),
            None,
            cancel.as_ref().map(Cancel::flag),
            |_| None,
        )?;

        // Captures nest (a string inside a macro call); the innermost one colors the text.
        let mut open: Vec<&'static str> = Vec::new();
        // The first event is checked: a parse that took the budget ends it at once.
        let mut until_check = 1;
        for event in events {
            until_check -= 1;
            if until_check == 0 {
                until_check = EVENTS_PER_CHECK;
                if started.elapsed() > budget {
                    return Err(tree_sitter_highlight::Error::Cancelled);
                }
            }

            match event? {
                HighlightEvent::HighlightStart(highlight) => open.push(STYLES[highlight.0].1),
                HighlightEvent::HighlightEnd => {
                    open.pop();
                }
                HighlightEvent::Source { start, end } => {
                    lines.push(open.last().copied().unwrap_or(""), start..end);
                }
            }
        }

        Ok(())
    })
}

/// Flat CSR storage of highlighted lines: all tokens live in one contiguous `Vec` and
/// `line_ends[i]` stores the exclusive end index into `tokens` for line `i`. Serializes as the
/// exact JSON array-of-arrays `[[class, text], ...]` expected by the page while using 2 heap
/// allocations instead of one `Vec` per line.
#[derive(Debug)]
pub(crate) struct HighlightedLines<'a> {
    tokens: Vec<Token<'a>>,
    line_ends: Vec<usize>,
}

impl<'a> HighlightedLines<'a> {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.line_ends.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &[Token<'a>]> {
        let mut start = 0;
        self.line_ends.iter().map(move |&end| {
            let slice = &self.tokens[start..end];
            start = end;
            slice
        })
    }
}

#[cfg(test)]
impl<'a> std::ops::Index<usize> for HighlightedLines<'a> {
    type Output = [Token<'a>];

    fn index(&self, index: usize) -> &Self::Output {
        self.iter().nth(index).expect("the text has that line")
    }
}

impl Serialize for HighlightedLines<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.line_ends.len()))?;
        for line in self.iter() {
            seq.serialize_element(line)?;
        }
        seq.end()
    }
}

impl std::fmt::Debug for Highlighter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The grammars built so far, each by its first extension; the configurations
        // themselves have no `Debug`.
        let built: Vec<&str> = GRAMMARS
            .iter()
            .zip(&self.configurations)
            .filter(|(_, configuration)| configuration.get().is_some())
            .map(|(grammar, _)| grammar.extensions[0])
            .collect();
        f.debug_struct("Highlighter")
            .field("built", &built)
            .finish_non_exhaustive()
    }
}

/// Collects styled slices of one text directly into flat line storage, avoiding per-line `Vec`
/// allocations.
struct Lines<'a> {
    text: &'a str,
    tokens: Vec<Token<'a>>,
    /// Exclusive end indices into `tokens` for every completed line.
    line_ends: Vec<usize>,
    /// Start index into `tokens` of the line currently being filled.
    line_start: usize,
    /// Byte end offset of the most recently pushed token on the current line, used to coalesce
    /// adjacent tokens of the same class.
    last_end: usize,
}

impl<'a> Lines<'a> {
    /// Lines for `text`, with room for the tokens a colored file of its size has when
    /// `colored`; a plain file is one token a line, and reserves nothing by its size, which can
    /// be far more than a long-lined file has lines.
    fn new(text: &'a str, colored: bool) -> Self {
        let estimated_lines = if colored { text.len() / 40 + 1 } else { 16 };
        Self {
            text,
            tokens: Vec::with_capacity(estimated_lines.saturating_mul(2)),
            line_ends: Vec::with_capacity(estimated_lines),
            line_start: 0,
            last_end: 0,
        }
    }

    /// Appends `range` of the text with `class`, starting a new line at every `\n`.
    fn push(&mut self, class: &'static str, range: Range<usize>) {
        let mut start = range.start;
        for piece in self.text[range].split_inclusive('\n') {
            let end = start + piece.len();
            let content = piece.strip_suffix('\n').unwrap_or(piece);
            self.push_on_line(class, start..start + content.len());
            if piece.ends_with('\n') {
                self.end_line();
            }

            start = end;
        }
    }

    /// Ends the current line at a `\n`, dropping the `\r` of a `\r\n` ending.
    ///
    /// The `\r` is removed here and not in `push`, because the highlighter may end one range
    /// between the `\r` and the `\n`.
    fn end_line(&mut self) {
        if self.tokens.len() > self.line_start
            && let Some((_, last)) = self.tokens.last_mut()
            && let Some(stripped) = last.strip_suffix('\r')
        {
            if stripped.is_empty() {
                self.tokens.pop();
            } else {
                *last = stripped;
            }
        }

        let end = self.tokens.len();
        self.line_ends.push(end);
        self.line_start = end;
        self.last_end = 0;
    }

    fn push_on_line(&mut self, class: &'static str, range: Range<usize>) {
        if range.is_empty() {
            return;
        }

        // Adjacent ranges of one class become one token: fewer elements for the page to build.
        if self.tokens.len() > self.line_start
            && let Some((last_class, last)) = self.tokens.last_mut()
            && *last_class == class
            && self.last_end == range.start
        {
            let merged_start = self.last_end - last.len();
            *last = &self.text[merged_start..range.end];
        } else {
            self.tokens.push((class, &self.text[range.clone()]));
        }
        self.last_end = range.end;
    }

    fn finish(mut self) -> HighlightedLines<'a> {
        // A file that ends with a newline has no line after it, and an empty file has no
        // lines at all: the count then agrees with `str::lines`, which `notes` uses.
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.line_ends.push(self.tokens.len());
        }
        HighlightedLines {
            tokens: self.tokens,
            line_ends: self.line_ends,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The module invariant, as a function: what the tokens say the file contains.
    fn rejoin(lines: &HighlightedLines<'_>) -> String {
        let lines: Vec<String> = lines
            .iter()
            .map(|line| line.iter().map(|(_, text)| *text).collect())
            .collect();
        lines.join("\n")
    }

    fn normalized(text: &str) -> String {
        let text = text.replace("\r\n", "\n");
        text.strip_suffix('\n').unwrap_or(&text).to_owned()
    }

    #[test]
    fn tokens_rejoin_to_the_input() {
        let highlighter = Highlighter::new();
        let cases = [
            ("empty.rs", ""),
            ("one.rs", "fn main() {}"),
            ("newline.rs", "fn main() {}\n"),
            ("blank_lines.rs", "\n\nfn a() {}\n\n\nfn b() {}\n"),
            ("crlf.rs", "fn a() {}\r\n// note\r\n\r\nfn b() {}\r\n"),
            // Tokens that span lines: a block comment and a string literal.
            ("spans.rs", "/* one\n   two */\nconst S: &str = \"a\nb\";\n"),
            ("unicode.rs", "// héllo wörld ✓\nlet s = \"日本語\";\n"),
            ("broken.rs", "fn ( { \"unterminated\n"),
            ("notes.txt", "plain\ntext\r\nwith both endings\n"),
            ("no_extension", "x\n"),
        ];

        for (path, text) in cases {
            let lines = highlighter.lines(path, text).unwrap();
            assert_eq!(rejoin(&lines), normalized(text), "{path}");
        }
    }

    #[test]
    fn every_short_text_keeps_its_text_and_its_line_count() {
        // Every string of up to five characters from an alphabet that opens and closes Rust
        // comments and strings and mixes both line endings. The fixed cases above miss what
        // this found once: an empty file came back as one line.
        let alphabet = ['a', '\n', '\r', '"', '/', '*'];
        let highlighter = Highlighter::new();
        let mut texts = vec![String::new()];
        let mut longest = vec![String::new()];
        for _ in 0..5 {
            longest = longest
                .iter()
                .flat_map(|text| alphabet.iter().map(move |c| format!("{text}{c}")))
                .collect();
            texts.extend(longest.iter().cloned());
        }

        for text in &texts {
            for path in ["a.rs", "a.txt"] {
                let lines = highlighter.lines(path, text).unwrap();
                assert_eq!(rejoin(&lines), normalized(text), "{path} {text:?}");
                assert_eq!(lines.len(), text.lines().count(), "{path} {text:?}");
                for (line, source) in lines.iter().zip(text.lines()) {
                    assert_eq!(
                        line.is_empty(),
                        source.is_empty(),
                        "{path} {text:?}: a blank line, and only one, has no tokens"
                    );
                }

                // Adjacent text of one class is one token: fewer elements for the page.
                for line in lines.iter() {
                    let repeated = line.windows(2).any(|pair| pair[0].0 == pair[1].0);
                    assert!(!repeated, "{path} {text:?}: {line:?}");
                }
            }
        }
    }

    #[test]
    fn debug_names_the_grammars_built_so_far() {
        let highlighter = Highlighter::new();
        assert_eq!(format!("{highlighter:?}"), "Highlighter { built: [], .. }");
        highlighter.lines("a.rs", "fn a() {}\n").unwrap();
        highlighter.lines("a.txt", "plain\n").unwrap();
        assert_eq!(
            format!("{highlighter:?}"),
            "Highlighter { built: [\"rs\"], .. }"
        );
    }

    #[test]
    fn a_macro_a_parameter_a_lifetime_an_attribute_and_a_number_have_classes_of_their_own() {
        let highlighter = Highlighter::new();
        let text = "#[inline]\nfn f<'a>(near: &'a str) { println!(\"x\"); }\n";

        let rust = highlighter.lines("main.rs", text).unwrap();
        let classes = |line: &[Token<'_>], class: &str| -> String {
            line.iter()
                .filter(|(of, _)| *of == class)
                .map(|(_, text)| *text)
                .collect()
        };
        assert!(classes(&rust[0], "at").contains("inline"), "{:?}", &rust[0]);
        assert!(rust[1].contains(&("pa", "near")), "{:?}", &rust[1]);
        assert!(classes(&rust[1], "lt").contains('a'), "{:?}", &rust[1]);
        assert!(
            classes(&rust[1], "mc").contains("println"),
            "{:?}",
            &rust[1]
        );
        // A function's own name stays a function's, though `function.macro` begins with it.
        assert!(rust[1].contains(&("f", "f")), "{:?}", &rust[1]);

        let js = highlighter.lines("a.js", "const a = 12;\n").unwrap();
        assert!(js[0].contains(&("nu", "12")), "{:?}", &js[0]);

        // Rust's own query calls a number a built-in constant, as it does `true`.
        let numbers = highlighter
            .lines(
                "n.rs",
                "const A: f32 = 1.5 + 2 as f32;\nconst B: bool = true;\n",
            )
            .unwrap();
        assert!(numbers[0].contains(&("nu", "1.5")), "{:?}", &numbers[0]);
        assert!(numbers[0].contains(&("nu", "2")), "{:?}", &numbers[0]);
        assert!(numbers[1].contains(&("o", "true")), "{:?}", &numbers[1]);
    }

    /// The parameters `text`, the file `path`, has coloured, in order, those of a line together.
    fn parameters(path: &str, text: &str) -> Vec<String> {
        let highlighter = Highlighter::new();
        let lines = highlighter.lines(path, text).unwrap();
        let of = |line: &[Token<'_>]| {
            let named = line.iter().filter(|(class, _)| *class == "pa");
            named.map(|(_, text)| *text).collect::<Vec<_>>().join(" ")
        };

        lines.iter().map(of).collect()
    }

    #[test]
    fn a_parameter_has_its_colour_where_it_is_used_too_in_each_language() {
        let rust = "\
fn f(near: &str, cb: fn(u8), config: C) -> S {
    cb(near.len());
    println!(\"{}\", near);
    let far = |near, by| near + by;
    config::load(far.near);
    let cb = cb;
    cb(1);
    if let Some(near) = other { use_it(near) }
    S { config, near: near }
}
fn g() { near; }
fn h((a, b): P, &c: &u8, S { d }: S) { a + b + c + d; a::x(); }
";
        assert_eq!(
            parameters("a.rs", rust),
            [
                "near cb config",
                "cb near",
                "near",
                "near by near by",
                "",
                "cb",
                "",
                "",
                "config near",
                "",
                "",
                "a b c d a b c d"
            ]
        );

        // A name that is no parameter, though one is called the same.
        let others = "\
type F = fn(path: u8);
fn f() { path(1); }
fn g<'a>(a: &'a str, format: u8, ended: &ended::Ends) { format!(\"{}\", format); }
";
        assert_eq!(
            parameters("a.rs", others),
            ["path", "", "a format ended format"]
        );
        let tags = "function f({ label }) { return <label>{label}</label>; }\n";
        for path in ["a.jsx", "a.tsx"] {
            assert_eq!(parameters(path, tags), ["label label"], "{path}");
        }

        let js = "\
function f(near, cb = 1, ...rest) { cb(near, rest); }
const g = near => near + far;
const h = ({ a, b: c, d = 1 }, [e]) => ({ a, b: c, k: d + e });
function* i(near) { yield near; }
near;
function j(near) { { const near = 1; k(near); } return near.near; }
";
        let every = [
            "near cb rest cb near rest",
            "near near",
            "a c d e a c d e",
            "near near",
            "",
            "near near",
        ];
        for path in ["a.js", "a.ts", "a.tsx"] {
            assert_eq!(parameters(path, js), every, "{path}");
        }

        let ts = "\
type F = (near: string) => void;
near;
function f(near: string, far?: number) { return g(near, far); }
";
        assert_eq!(parameters("a.ts", ts), ["near", "", "near far near far"]);
    }

    #[test]
    fn rust_gets_classes_and_other_files_stay_plain() {
        let highlighter = Highlighter::new();
        let text = "// note\nfn main() { let s = \"hi\"; }\n";

        let rust = highlighter.lines("main.rs", text).unwrap();
        assert_eq!(rust[0], [("m", "// note")]);
        assert!(rust[1].contains(&("k", "fn")), "{:?}", &rust[1]);
        assert!(rust[1].contains(&("f", "main")), "{:?}", &rust[1]);
        assert!(rust[1].contains(&("s", "\"hi\"")), "{:?}", &rust[1]);

        let plain = highlighter.lines("main.txt", text).unwrap();
        assert_eq!(plain[1], [("", "fn main() { let s = \"hi\"; }")]);
    }

    #[test]
    fn a_file_over_the_limit_comes_back_plain_and_one_at_it_colored() {
        let highlighter = Highlighter::new();

        // Exactly the limit: lines of `fn a() {}`, padded with slashes when the limit is not a
        // whole number of them.
        let line = "fn a() {}\n";
        let mut text = line.repeat(MAX_HIGHLIGHTED / line.len());
        text.push_str(&"/".repeat(MAX_HIGHLIGHTED - text.len()));
        assert_eq!(text.len(), MAX_HIGHLIGHTED);

        // With time enough: a debug build takes longer than the budget on 2 MB.
        let at = highlighter
            .lines_within("big.rs", &text, Duration::from_secs(600))
            .unwrap();
        assert_eq!(at[0][0], ("k", "fn"), "at the limit the file is colored");

        text.push('/');

        let over = highlighter.lines("big.rs", &text).unwrap();
        assert_eq!(over[0], [("", "fn a() {}")], "over it, plain");
    }

    #[test]
    fn a_file_that_takes_too_long_to_color_comes_back_plain_with_its_text() {
        let highlighter = Highlighter::new();
        let text = "var a = 1;\n".repeat(5_000);
        let colored = highlighter
            .lines_within("big.js", &text, Duration::from_secs(60))
            .unwrap();
        assert_eq!(colored[0][0], ("k", "var"));

        let plain = highlighter
            .lines_within("big.js", &text, Duration::ZERO)
            .unwrap();
        assert_eq!(plain.len(), colored.len());
        assert_eq!(plain[0], [("", "var a = 1;")]);
        assert_eq!(plain[4_999], [("", "var a = 1;")]);
    }

    /// Names resolved against every definition in scope, with no colored capture between
    /// them: the highlighter emits no event, so only its cancellation flag ends the work.
    #[test]
    fn a_file_with_no_event_to_check_the_clock_at_still_stops_at_the_budget() {
        let highlighter = Highlighter::new();
        let names: Vec<String> = (0..8_000).map(|n| format!("a{n}")).collect();
        let text = format!("var {};\n{};\n", names.join(","), names.join("+"));
        let budget = Duration::from_millis(100);
        let started = Instant::now();
        let plain = highlighter.lines_within("big.js", &text, budget).unwrap();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "took {took:?}");
        assert_eq!(plain.len(), 2);
        assert_eq!(plain[1].len(), 1, "the names come back plain, not colored");
    }

    #[test]
    fn every_grammar_colors_its_language_and_keeps_the_text() {
        let highlighter = Highlighter::new();

        // A file for every row of GRAMMARS, with tokens only that row's own queries color:
        // a JSX tag needs the JSX query, a type annotation needs the TypeScript one.
        let cases: [(&str, &str, &[Token<'_>]); 11] = [
            ("a.rs", "fn main() {}\n", &[("k", "fn")]),
            ("a.js", "function f() { return 1; }\n", &[("k", "function")]),
            ("a.jsx", "const a = <div>hi</div>;\n", &[("k", "div")]),
            ("a.ts", "const x: number = 1;\n", &[("t", "number")]),
            (
                "a.tsx",
                "const a: number = <div/>;\n",
                &[("t", "number"), ("k", "div")],
            ),
            ("a.py", "def f():\n    return 'x'\n", &[("k", "def")]),
            ("a.go", "func main() {}\n", &[("k", "func")]),
            ("a.json", "{\"a\": 12}\n", &[("nu", "12")]),
            ("a.toml", "name = \"x\"\n", &[("s", "\"x\"")]),
            ("Cargo.lock", "name = \"x\"\n", &[("s", "\"x\"")]),
            ("a.sh", "if true; then echo hi; fi\n", &[("k", "if")]),
        ];
        for grammar in GRAMMARS {
            let covered = cases.iter().any(|(path, _, _)| {
                grammar
                    .extensions
                    .iter()
                    .any(|extension| path.ends_with(&format!(".{extension}")))
            });
            assert!(covered, "no case for {:?}", grammar.extensions);
        }

        for (path, text, expected) in cases {
            let lines = highlighter.lines(path, text).unwrap();
            for token in expected {
                assert!(
                    lines[0].contains(token),
                    "{path}: {token:?} in {:?}",
                    &lines[0]
                );
            }
            assert_eq!(rejoin(&lines), normalized(text), "{path}");
        }
    }

    /// Without the guard this test ends the whole run: the parser aborts the process.
    #[test]
    fn python_nested_past_what_its_scanner_holds_is_plain() {
        let nested = |step: &str, depth: usize| {
            let mut text = String::new();
            for level in 0..depth {
                text.push_str(&step.repeat(level));
                text.push_str("if a:\n");
            }
            text.push_str(&step.repeat(depth));
            text.push_str("b = 'c'\n");

            text
        };
        let highlighter = Highlighter::new();
        let is_colored = |text: &str| highlighter.lines("a.py", text).unwrap()[0].len() > 1;
        assert!(is_colored(&nested(" ", 200)));

        // By spaces, by tabs, and by blanks that a backslash carries to the next line.
        for deep in [
            nested(" ", 600),
            nested("\t", 600),
            nested(" \\\n", 600),
            nested(" \\\r\n", 600),
        ] {
            assert!(!is_colored(&deep));
            let grammar = tags_grammar("a.py").unwrap();
            assert!(!grammar.is_safe_for(&deep));
        }
    }

    #[test]
    fn yaml_is_colored_by_a_file_s_extension_and_a_fence_s_name() {
        let highlighter = Highlighter::new();
        let text = "name: x\r\n";
        for lines in [
            highlighter.lines("ci/a.YML", text).unwrap(),
            highlighter.block("yaml", text).unwrap(),
        ] {
            assert_eq!(lines[0], [("f", "name"), ("p", ":"), ("", " "), ("s", "x")]);
            assert_eq!(rejoin(&lines), "name: x");
        }
    }

    #[test]
    fn every_tags_query_compiles_and_names_known_kinds() {
        // A definition whose kind the index does not know would be dropped from it
        // (`DefinitionKind::from_capture`): a grammar crate's update that adds one fails here.
        for (row, grammar) in GRAMMARS.iter().enumerate() {
            let Some(_) = grammar.tags else { continue };
            let configuration = TagsGrammar(row).configuration();
            for name in configuration.query.capture_names() {
                if let Some(kind) = name.strip_prefix("definition.") {
                    assert!(
                        crate::definitions::DefinitionKind::from_capture(kind).is_some(),
                        "{:?}: {name}",
                        grammar.extensions
                    );
                }
            }
        }
    }

    #[test]
    fn no_extension_belongs_to_two_grammars() {
        let mut extensions: Vec<&str> = GRAMMARS
            .iter()
            .flat_map(|grammar| grammar.extensions.iter().copied())
            .collect();
        let count = extensions.len();

        extensions.sort_unstable();
        extensions.dedup();
        assert_eq!(extensions.len(), count);
    }

    #[test]
    fn extension_match_ignores_case() {
        let highlighter = Highlighter::new();

        let lines = highlighter.lines("MAIN.RS", "fn main() {}\n").unwrap();

        assert!(lines[0].contains(&("k", "fn")));
    }
}
