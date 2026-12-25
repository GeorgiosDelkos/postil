//! The marks the code shows for the team's memories of a file: which line each one is about
//! (docs/review-assist.md, "Marks in the code").
//!
//! hippius-mem ties a memory to a file, by a `path:` tag, and never to a line. Its summary mostly
//! names the function or type it is about, so the memory goes on the line that defines that
//! name, or on the first that uses it when the file defines none of its names. One that names
//! nothing in the file, or only names it defines more than once, has no line: a mark on the wrong
//! line is worse than none.

use serde::Serialize;

use super::client::{Pointer, Recall};
use crate::definitions::FileDefinitions;

/// The memories tied to a file, as the page gets them.
#[derive(Debug, Serialize)]
pub(crate) struct Marks {
    memories: Vec<Mark>,
}

/// One memory, and where it is.
#[derive(Debug, Serialize)]
struct Mark {
    #[serde(flatten)]
    pointer: Pointer,
    /// 1-based: the line that defines or first uses what the memory names, or `None` for the
    /// whole file.
    line: Option<u32>,
}

impl Marks {
    /// Places the memories of `recall` in the file that `read` reads, which is not called for
    /// none.
    pub(crate) fn new(recall: Recall, read: impl FnOnce() -> FileDefinitions) -> Self {
        if recall.pointers.is_empty() {
            return Self {
                memories: Vec::new(),
            };
        }

        let file = read();
        let memories = recall
            .pointers
            .into_iter()
            .map(|pointer| Mark {
                line: line_of(&pointer.summary, &file),
                pointer,
            })
            .collect();

        Self { memories }
    }
}

/// The line of the first name in `summary` that `file` defines once. `Runner::send` is about
/// `send`, and only in a file `Runner` can be in: `child::run` is no other file's `run`. A name
/// others are qualified by counts only when nothing else is defined there, and only a type's: the
/// module of `thread::forget` is no function `thread`. With no definition, the line is the first
/// that uses a name.
fn line_of(summary: &str, file: &FileDefinitions) -> Option<u32> {
    let (qualifiers, names): (Vec<_>, Vec<_>) = code_names(summary)
        .into_iter()
        .partition(|name| name.qualifier);

    let types = qualifiers
        .iter()
        .filter(|name| name.text.starts_with(char::is_uppercase));
    let defined = names
        .iter()
        .chain(types)
        .filter(|name| match name.owner {
            Owner::None => true,
            Owner::Named { owner, .. } => file.owns(owner),
            Owner::Unread => false,
        })
        .find_map(|name| match file.lines.get(name.text)?.as_slice() {
            [line] => Some(*line),
            _ => None,
        });

    defined.or_else(|| names.iter().find_map(|name| use_of(name, file)))
}

/// The line of `file` that declares or first uses `name`, which is not among its definitions. A
/// name qualified in the summary is looked for as it is there, and any other only when it cannot
/// be a plain word.
fn use_of(name: &CodeName<'_>, file: &FileDefinitions) -> Option<u32> {
    if file.lines.contains_key(name.text) {
        return None;
    }

    match name.owner {
        Owner::Named { whole, .. } => file.first_use(whole),
        Owner::None if is_code_shaped(name.text) => file.first_use(name.text),
        Owner::None | Owner::Unread => None,
    }
}

/// A name of code in a memory's summary.
struct CodeName<'a> {
    text: &'a str,
    owner: Owner<'a>,
    /// Whether another name follows it after `::`.
    qualifier: bool,
}

/// What a name is qualified by.
#[derive(Clone, Copy)]
enum Owner<'a> {
    None,
    Named {
        owner: &'a str,
        /// The owner and the name, with what joins them.
        whole: &'a str,
    },
    /// Something that is no plain name, as in `Vec<T>::new`.
    Unread,
}

/// The names in `summary` that are written as code. A plain word is left out, since a file may
/// define `new` or `open` and the summary mean the English word; so is a part of a path.
fn code_names(summary: &str) -> Vec<CodeName<'_>> {
    let mut names = Vec::new();
    let mut last: &str = "";
    let mut at = 0;
    while let Some(found) = summary[at..].find(is_name_part) {
        let start = at + found;
        let end = summary[start..]
            .find(|part| !is_name_part(part))
            .map_or(summary.len(), |length| start + length);
        let (before, text, after) = (&summary[..start], &summary[start..end], &summary[end..]);
        let between = &summary[at..start];
        let previous = std::mem::replace(&mut last, text);
        let named = Owner::Named {
            owner: previous,
            whole: &summary[at - previous.len()..end],
        };
        at = end;

        let in_path = before.ends_with('/') || after.starts_with('/') || is_dotted(after);
        if in_path {
            continue;
        }

        let owner = if !before.ends_with("::") {
            // `keys` of `Object.keys()` is a member too, of what its dot follows.
            match between {
                "." if !is_code_shaped(text) => named,
                _ => Owner::None,
            }
        } else if between == "::" && !previous.is_empty() {
            named
        } else {
            Owner::Unread
        };

        // Alone between backticks: in `git stash`, neither word is a name.
        let quoted = before.ends_with('`') && after.starts_with('`');
        let called = after.starts_with('(') && !after.starts_with("(s)");
        let qualifier = after.starts_with("::");
        if quoted || called || qualifier || before.ends_with("::") || is_code_shaped(text) {
            names.push(CodeName {
                text,
                owner,
                qualifier,
            });
        }
    }

    names
}

fn is_name_part(part: char) -> bool {
    part.is_alphanumeric() || part == '_' || part == '$'
}

/// Whether what follows a name goes on after a dot: a file's extension, or an object's member.
fn is_dotted(after: &str) -> bool {
    after
        .strip_prefix('.')
        .is_some_and(|rest| rest.starts_with(is_name_part))
}

/// Whether `name` is in snake case or camel case, which no plain word is.
fn is_code_shaped(name: &str) -> bool {
    let humped = name
        .chars()
        .zip(name.chars().skip(1))
        .any(|(one, next)| one.is_lowercase() && next.is_uppercase());

    humped || name.trim_matches('_').contains('_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    /// The line `summary` goes on in the file `path` holding `source`. The folder is named after
    /// `path`, so each test gives its own: they run in parallel.
    fn placed(path: &str, source: &str, summary: &str) -> Option<u32> {
        let dir = TempDir::new(&format!("marks-{}", path.replace('/', "-")));
        let full = dir.path().join("source");
        std::fs::write(&full, source).unwrap();

        line_of(summary, &FileDefinitions::read(path, &full))
    }

    #[test]
    fn a_memory_goes_on_the_definition_it_names() {
        let source = "struct Runner;\nfn defuse() {}\nimpl Runner {\n    fn at_gate(&self) {}\n}\n\
                      impl fmt::Debug for Other {\n    fn close(&self) {}\n}\nfn read_all() {}\n";

        for (summary, line) in [
            ("Runner::at_gate refreshes first", Some(4)),
            // `start_plan` is in another file: what it belongs to is the next best.
            ("Runner::start_plan is no stage", Some(1)),
            ("read_all (src/closing.rs) is quadratic", Some(9)),
            ("text goes through `defuse` first", Some(2)),
            ("text goes through defuse() first", Some(2)),
            // The file is the module `closing`, and implements `Other`, which it does not define.
            ("closing::defuse is per line", Some(2)),
            ("Other::close ends it", Some(7)),
            ("é→read_all… ends", Some(9)),
            ("nothing here is named", None),
        ] {
            assert_eq!(placed("src/closing.rs", source, summary), line, "{summary}");
        }

        assert_eq!(
            placed("src/closing/mod.rs", source, "closing::defuse"),
            Some(2)
        );
    }

    #[test]
    fn a_name_the_file_only_uses_places_a_memory_on_its_first_use() {
        let source = "use crate::Memory;\n// kept_run is said here first.\n\
                      struct Plan { kept_run: u32 }\nfn go() {\n    Memory::taste(kept_run);\n\
                      let kept_runs = Vec::new();\n}\n";

        for (summary, line) in [
            ("Plan2.kept_run is the base", Some(3)),
            ("Memory::taste waits 5 s", Some(5)),
            ("kept_runs is a list", Some(6)),
            // What the file defines comes first.
            ("kept_run is read in `go`", Some(4)),
            ("Memory::recall is not used here", None),
            ("`taste` alone is a plain word", None),
        ] {
            assert_eq!(placed("src/uses.rs", source, summary), line, "{summary}");
        }

        let script = "import {\n  drawMark,\n  other,\n} from \"./marks.js\";\n/* drawMark\n\
                      \x20  drawMark */\ngo(LAST_LINE);\ndrawMark(1);\nstore.list();\n\
                      const LAST_LINE = 3;\n";
        for (summary, line) in [
            ("drawMark clears the row", Some(8)),
            // Its declaration, which the definitions leave out, comes before its first use.
            ("LAST_LINE is a guess", Some(10)),
            ("store.list() is sorted", Some(9)),
        ] {
            assert_eq!(placed("ui/uses.js", script, summary), line, "{summary}");
        }

        let scoped =
            "pub(super) use crate::a::{\n    kept_run,\n};\nfn go() {\n    *kept_run = 1;\n}\n";
        assert_eq!(
            placed("src/scoped.rs", scoped, "kept_run is reset"),
            Some(5)
        );

        let css = ".a {}\n.b { --code_width: 3px; }\n";
        assert_eq!(
            placed("ui/uses.css", css, "code_width is in pixels"),
            Some(2),
            "a language without definitions"
        );
    }

    #[test]
    fn a_name_that_is_not_the_file_s_own_places_nothing() {
        let source = "fn new() {}\nfn run() {}\nfn stash() {}\nfn keys() {}\nfn memory_routes() {}\n\
                      fn file() {}\nmod a { fn from_str() {} }\nmod b { fn from_str() {} }\n";

        for summary in [
            "a new reader must refresh",
            "src/child.rs child::run gives a second",
            "Vec::new and Vec<T>::new allocate nothing",
            "a separate `git stash` is not seen",
            "Object.keys() keeps the order",
            "src/site/memory_routes.rs answers at once",
            "memory_routes.js draws it",
            "the file(s) it changed",
            "from_str takes no blank",
            "a stop races stash::forget",
        ] {
            assert_eq!(placed("src/a.rs", source, summary), None, "{summary}");
        }
    }
}
