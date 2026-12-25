//! The marks the code shows for the team's memories of a file: which line each one is about
//! (docs/review-assist.md, "Marks in the code").
//!
//! hippius-mem ties a memory to a file, by a `path:` tag, and never to a line. Its summary mostly
//! names the function or type it is about, so the memory goes on the line that defines that
//! name. One that names none, or only names the file defines more than once, has no line: a mark
//! on the wrong line is worse than none.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use super::client::{Pointer, Recall};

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
    /// 1-based: the line that defines what the memory names, or `None` for the whole file.
    line: Option<u32>,
}

impl Marks {
    /// Places the memories of `recall` in a file whose definitions are on the lines `defined`.
    pub(crate) fn new(recall: Recall, defined: &HashMap<Arc<str>, Vec<u32>>) -> Self {
        let memories = recall
            .pointers
            .into_iter()
            .map(|pointer| Mark {
                line: line_of(&pointer.summary, defined),
                pointer,
            })
            .collect();

        Self { memories }
    }
}

/// The line of the first name in `summary` that is defined once in the file. `Runner::send` is
/// about `send`: a qualifier counts only when no other name is found.
fn line_of(summary: &str, defined: &HashMap<Arc<str>, Vec<u32>>) -> Option<u32> {
    let (qualifiers, names): (Vec<_>, Vec<_>) = code_names(summary)
        .into_iter()
        .partition(|name| name.qualifier);

    names
        .iter()
        .chain(&qualifiers)
        .find_map(|name| match defined.get(name.text)?.as_slice() {
            [line] => Some(*line),
            _ => None,
        })
}

/// A name of code in a memory's summary.
struct CodeName<'a> {
    text: &'a str,
    /// Whether another name follows it after `::`.
    qualifier: bool,
}

/// The names in `summary` that are written as code. A plain word is left out, since a file may
/// define `new` or `open` and the summary mean the English word; so is a part of a path.
fn code_names(summary: &str) -> Vec<CodeName<'_>> {
    let mut names = Vec::new();
    let mut at = 0;
    while let Some(found) = summary[at..].find(is_name_part) {
        let start = at + found;
        let end = summary[start..]
            .find(|part| !is_name_part(part))
            .map_or(summary.len(), |length| start + length);
        at = end;

        let (before, text, after) = (&summary[..start], &summary[start..end], &summary[end..]);
        let in_path = before.ends_with('/') || after.starts_with('/') || is_dotted(after);
        if in_path {
            continue;
        }

        let quoted = before.matches('`').count() % 2 == 1;
        let called = after.starts_with('(') && !after.starts_with("(s)");
        let qualifier = after.starts_with("::");
        if quoted || called || qualifier || before.ends_with("::") || is_code_shaped(text) {
            names.push(CodeName { text, qualifier });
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

    /// The line `summary` goes on in a file with the definitions `defined`.
    fn placed(summary: &str, defined: &[(&str, &[u32])]) -> Option<u32> {
        let defined = defined
            .iter()
            .map(|(name, lines)| (Arc::from(*name), lines.to_vec()))
            .collect();

        line_of(summary, &defined)
    }

    #[test]
    fn a_memory_goes_on_the_definition_it_names() {
        let defined: &[(&str, &[u32])] = &[
            ("Runner", &[3]),
            ("has_pipeline_at_gate", &[40]),
            ("collectHtmlTag", &[7]),
            ("defuse", &[9]),
        ];

        for (summary, line) in [
            ("Runner::has_pipeline_at_gate refreshes first", Some(40)),
            // `start_plan_run` is in another file: what it belongs to is the next best.
            ("Runner::start_plan_run is no stage", Some(3)),
            ("collectHtmlTag (ui/markdown-html.js) is quadratic", Some(7)),
            ("text goes through `defuse` first", Some(9)),
            ("text goes through defuse() first", Some(9)),
            ("closing::defuse is per line", Some(9)),
            ("nothing here is named", None),
        ] {
            assert_eq!(placed(summary, defined), line, "{summary}");
        }
    }

    #[test]
    fn a_plain_word_a_path_and_a_name_defined_twice_place_nothing() {
        let defined: &[(&str, &[u32])] = &[
            ("new", &[5]),
            ("memory_routes", &[6]),
            ("file", &[7]),
            ("run_dialog", &[8]),
            ("from_str", &[10, 20]),
        ];

        for summary in [
            "a new reader must refresh",
            "src/site/memory_routes.rs answers at once",
            "run_dialog.js draws it",
            "the file(s) it changed",
            "from_str takes no blank",
        ] {
            assert_eq!(placed(summary, defined), None, "{summary}");
        }
    }

    #[test]
    fn a_name_beside_text_outside_ascii_is_read_whole() {
        assert_eq!(placed("é→read_all… ends", &[("read_all", &[4])]), Some(4));
    }
}
