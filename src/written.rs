//! A title and a text an agent wrote between marks at the end of its reply, which Postil then
//! opens on GitHub as they are: a new issue (`<issue>`, `site/issue_routes.rs`) or a pull
//! request (`<pull-request>`, `run/pipeline.rs`).
//!
//! The marks are told to the agent in words ([`marks`]), never shown as a form: a reply that
//! says its instructions back holds nothing that reads as one.

use std::ops::Range;

/// The mark a new issue is written between.
pub(crate) const ISSUE: &str = "issue";

/// The mark a pull request's title and text are written between.
pub(crate) const PULL_REQUEST: &str = "pull-request";

/// GitHub refuses a title longer than 256 characters, and a body longer than 65536.
pub(crate) const TITLE_MAX: usize = 240;
pub(crate) const BODY_MAX: usize = 65_000;

/// What a reply held between its marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Written {
    /// On one line, at most [`TITLE_MAX`] characters.
    pub(crate) title: String,
    /// At most [`BODY_MAX`] characters, and a line that says so when it was cut.
    pub(crate) body: String,
    /// Where in the reply it is, from its opening mark to the end of its closing one: what a
    /// reader that shows the title and the text apart leaves out of the reply.
    pub(crate) span: Range<usize>,
}

/// How the agent is told to write the marks of `mark`: each on a line of its own, the title
/// on one line, the body under it.
pub(crate) fn marks(mark: &str) -> String {
    format!(
        "Write `<{mark}>` on a line of its own; on the next line the title between `<title>` \
         and `</title>`; then `<body>` on a line of its own, the body under it, and `</body>` \
         on a line of its own; and last `</{mark}>` on a line of its own."
    )
}

/// The title and the body `reply` holds between the marks of `mark`, or `None` when it holds
/// none. It starts at the first `<mark>` that a title and a body follow, with nothing but
/// space between the marks, so that neither a mention of the marks before it nor one in its
/// body is taken for it; its body runs to the last `</body>` that the closing mark follows,
/// so that the Markdown may hold one of its own and the words after the block may too.
pub(crate) fn parse(reply: &str, mark: &str) -> Option<Written> {
    let open = format!("<{mark}>");
    let close = format!("</{mark}>");
    let mut from = 0;
    while let Some(at) = reply[from..].find(&open) {
        let start = from + at;
        from = start + open.len();
        if let Some((title, body, end)) = written_at(&reply[from..], &close) {
            return Some(Written {
                title,
                body,
                span: start..from + end,
            });
        }
    }

    None
}

/// The title and the body whose opening mark `rest` follows, if a whole one does, and where
/// in `rest` it ends: after the `close` that follows its body, or after its body when none
/// does.
fn written_at(rest: &str, close: &str) -> Option<(String, String, usize)> {
    const BODY_END: &str = "</body>";

    let after_title = rest.trim_start().strip_prefix("<title>")?;
    let (title, after) = after_title.split_once("</title>")?;
    let text = after.trim_start().strip_prefix("<body>")?;
    // The body ends at the last `</body>` the closing mark follows: words after the block,
    // such as a report that names `</body>`, are not its. Without the closing mark, at the
    // last `</body>`.
    let body_len = text
        .rmatch_indices(BODY_END)
        .map(|(at, _)| at)
        .find(|&at| text[at + BODY_END.len()..].trim_start().starts_with(close))
        .or_else(|| text.rfind(BODY_END))?;
    let body = text[..body_len].trim();

    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(TITLE_MAX).collect();
    if title.is_empty() || body.is_empty() {
        return None;
    }

    let mut cut: String = body.chars().take(BODY_MAX).collect();
    if cut.len() < body.len() {
        cut.push_str("\n\n_The text was longer than GitHub takes, and is cut here._");
    }

    let mut end = rest.len() - text.len() + body_len + BODY_END.len();
    let closed = rest[end..].trim_start();
    if closed.starts_with(close) {
        end = rest.len() - closed.len() + close.len();
    }

    Some((title, cut, end))
}

#[cfg(test)]
mod tests {
    use super::{BODY_MAX, ISSUE, PULL_REQUEST, marks, parse};

    fn title_and_body(reply: &str, mark: &str) -> Option<(String, String)> {
        parse(reply, mark).map(|written| (written.title, written.body))
    }

    #[test]
    fn it_is_the_first_whole_one_and_its_body_may_hold_the_marks() {
        let reply = "I read `ui/app.js`. The marks are `<issue>` and `<title>`.\n\n<issue>\n\
<title>  Book titles are\n written as HTML </title>\n<body>\n## What is wrong\n\nThe list \
writes `<body>` text as markup: `</body>` closes it. A reply is read for `<issue>`, as in\n\n\
<issue>\n<title>The title</title>\n<body>\nThe body\n</body>\n</issue>\n\n- [ ] Escaped\n\
</body>\n</issue>\nThat is all.";
        let written = parse(reply, ISSUE).unwrap();
        assert_eq!(written.title, "Book titles are written as HTML");
        assert!(written.body.starts_with("## What is wrong"), "{written:?}");
        assert!(written.body.contains("<title>The title</title>"));
        assert!(written.body.ends_with("- [ ] Escaped"), "{written:?}");

        // From the mark that opens it to the one that closes it, and no further.
        assert!(reply[..written.span.start].ends_with("`<title>`.\n\n"));
        assert!(reply[written.span.clone()].starts_with("<issue>\n<title>  Book"));
        assert!(reply[written.span.clone()].ends_with("Escaped\n</body>\n</issue>"));
        assert_eq!(&reply[written.span.end..], "\nThat is all.");

        // The marks of another kind are not these.
        assert_eq!(parse(reply, PULL_REQUEST), None);
    }

    #[test]
    fn words_after_the_block_that_name_its_marks_are_not_its_body() {
        let reply = "<pull-request>\n<title>Load it late</title>\n<body>\nThe tag is before \
`</body>` now.\n</body>\n</pull-request>\n\nLoad the script just before </body> in index.html.";
        let written = parse(reply, PULL_REQUEST).unwrap();
        assert_eq!(written.body, "The tag is before `</body>` now.");
        assert_eq!(
            &reply[written.span.end..],
            "\n\nLoad the script just before </body> in index.html."
        );
    }

    #[test]
    fn one_never_closed_ends_with_its_body() {
        let reply = "Done.\n<pull-request><title>T</title><body>B</body>\nand more";
        let written = parse(reply, PULL_REQUEST).unwrap();
        assert_eq!(
            &reply[written.span],
            "<pull-request><title>T</title><body>B</body>"
        );

        // A closing mark only after other words is not its own.
        let late = "<pull-request><title>T</title><body>B</body> x </pull-request>";
        let written = parse(late, PULL_REQUEST).unwrap();
        assert_eq!(
            &late[written.span],
            "<pull-request><title>T</title><body>B</body>"
        );

        // Nor is the closing mark of another kind.
        let other = "<pull-request><title>T</title><body>B</body></issue>";
        assert!(!other[parse(other, PULL_REQUEST).unwrap().span].ends_with("</issue>"));
    }

    #[test]
    fn a_reply_without_a_whole_one_holds_none() {
        for reply in [
            "",
            "The fee is never capped.",
            "<issue><title>Only a title</title></issue>",
            "<issue><title></title><body>Text</body></issue>",
            "<issue><title>Title</title><body>  \n</body></issue>",
            "<issue><body>Text</body><title>Late</title></issue>",
            "<title>No issue</title><body>Text</body>",
            "<issue> is the mark, then <title>Title</title><body>Text</body>",
        ] {
            assert_eq!(parse(reply, ISSUE), None, "{reply}");
        }
        // The instructions said back are none, and one after them is.
        for mark in [ISSUE, PULL_REQUEST] {
            let told = marks(mark);
            assert!(told.contains(&format!("`<{mark}>` on a line")), "{told}");
            assert!(told.contains(&format!("`</{mark}>` on a line")), "{told}");
            assert_eq!(parse(&told, mark), None);

            let after = format!("{told}\n<{mark}><title>Fee</title><body>Uncapped</body></{mark}>");
            assert_eq!(
                title_and_body(&after, mark),
                Some(("Fee".to_owned(), "Uncapped".to_owned()))
            );
        }
    }

    #[test]
    fn a_title_and_a_body_longer_than_github_takes_are_cut_at_a_character() {
        let long = "é".repeat(300);
        let text = "ü".repeat(BODY_MAX + 10);
        let reply = format!("<issue><title>{long}</title><body>{text}</body></issue>");
        let (title, body) = title_and_body(&reply, ISSUE).unwrap();
        assert_eq!(title.chars().count(), 240);
        assert!(body.starts_with(&"ü".repeat(BODY_MAX)));
        assert!(
            body.ends_with("is cut here._"),
            "{}",
            &body[body.len() - 80..]
        );
        assert!(body.chars().count() < 65_536);

        let short = "<issue><title>T</title><body>Whole</body></issue>";
        assert_eq!(title_and_body(short, ISSUE).unwrap().1, "Whole");

        // Exactly as long as GitHub takes is not cut.
        let whole = format!(
            "<issue><title>T</title><body>{}</body></issue>",
            "ü".repeat(BODY_MAX)
        );
        assert_eq!(
            title_and_body(&whole, ISSUE).unwrap().1.chars().count(),
            BODY_MAX
        );
    }
}
