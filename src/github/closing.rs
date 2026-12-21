//! GitHub's closing keywords (`Fixes #12`, `closes: owner/repo#3`, `Resolved
//! https://github.com/o/r/issues/4`) in text Postil writes to GitHub. Merging a pull request
//! closes every issue its title, body or commits name that way, and the Hub reads the same
//! words to say an issue already has a pull request ([`crate::hub::closing_issue_numbers`]).
//! An agent's account of its work may mention another issue with such words ("whoever fixes
//! #1 should shorten the comment"), so [`defuse`] breaks each keyword that does not point at
//! the one issue the pull request is meant to close (docs/design.md, "Closing keywords").

/// GitHub's closing keywords, longest first so `closes` matches before `close`.
pub(crate) const KEYWORDS: &[&str] = &[
    "resolves", "resolved", "resolve", "closes", "closed", "close", "fixes", "fixed", "fix",
];

/// What [`defuse`] puts after a keyword's first letter: U+2060 WORD JOINER, invisible and
/// never a line break, so the text reads and wraps as it did while GitHub no longer sees the
/// keyword.
pub(crate) const JOINER: char = '\u{2060}';

/// How the text is read on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Markup {
    /// A pull request's title or body: GitHub ignores a keyword in a code span or a fenced
    /// block, which are left as written, so code stays as it can be copied.
    Markdown,
    /// A commit message, which is no Markdown: every keyword counts, backticks or not.
    Plain,
}

/// `text` with every closing keyword that points at an issue broken by [`JOINER`], except
/// one that points at issue `keep` as `#keep`, the form of the `Closes #N` line Postil writes.
/// A keyword that names no issue ("fixed the lock") stays as it is.
pub(crate) fn defuse(text: &str, keep: Option<u64>, markup: Markup) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<(u8, usize)> = None;
    for line in text.split_inclusive('\n') {
        // A fence opens or closes only on a line indented by three columns at most: at four,
        // the line is indented code, or inside a fence its text.
        if markup == Markup::Markdown && !indented_four(line) {
            let trimmed = line.trim_start();
            if let Some(open) = fence {
                if is_closing_fence(trimmed, open) {
                    fence = None;
                }
                out.push_str(line);
                continue;
            }
            if let Some(open) = parse_opening_fence(trimmed) {
                fence = Some(open);
                out.push_str(line);
                continue;
            }
        } else if fence.is_some() {
            out.push_str(line);
            continue;
        }
        defuse_line(line, keep, markup, &mut out);
    }

    out
}

/// [`defuse`] of one line, pushed onto `out`.
fn defuse_line(line: &str, keep: Option<u64>, markup: Markup, out: &mut String) {
    let bytes = line.as_bytes();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if markup == Markup::Markdown {
            // A backslash makes the punctuation after it literal: `\`` opens no code span.
            if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
                i += 2;
                continue;
            }
            if bytes[i] == b'`' {
                i = skip_inline_code_span(bytes, i);
                continue;
            }
        }
        let at_word_start =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !at_word_start || !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let rest = &line[i..];
        let Some(len) = KEYWORDS.iter().find_map(|kw| {
            let prefix = rest.get(..kw.len())?;
            prefix.eq_ignore_ascii_case(kw).then_some(kw.len())
        }) else {
            i += 1;
            continue;
        };
        if let Some(target) = closing_target(&rest[len..])
            && target != Target::Bare(keep)
        {
            out.push_str(&line[copied..=i]);
            out.push(JOINER);
            copied = i + 1;
        }
        i += len;
    }
    out.push_str(&line[copied..]);
}

/// Whether `line` starts with blanks four columns wide: four spaces, or a tab, which
/// reaches the fourth column wherever it stands among fewer than four spaces.
fn indented_four(line: &str) -> bool {
    let blanks = line.bytes().take_while(|b| matches!(b, b' ' | b'\t'));
    blanks.take(4).any(|b| b == b'\t') || line.starts_with("    ")
}

/// What a keyword points at.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// `#N`, this repository's issue N.
    Bare(Option<u64>),
    /// `owner/repo#N` or an issue's URL, whichever repository it names.
    Other,
}

/// What the words after a keyword point at, as GitHub reads them: `:` and blanks, or blanks
/// alone, then a reference; `None` for no reference.
fn closing_target(after: &str) -> Option<Target> {
    let colon = after.starts_with(':');
    let sep = &after[usize::from(colon)..];
    let blanks = sep
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    if !colon && blanks == 0 {
        return None;
    }

    let target = &sep[blanks..];
    if let Some(digits) = target.strip_prefix('#') {
        return issue_number(digits).map(|n| Target::Bare(Some(n)));
    }

    let token = target.split(char::is_whitespace).next().unwrap_or_default();
    if token.starts_with("https://") || token.starts_with("http://") {
        let (_, number) = token.split_once("/issues/")?;

        return issue_number(number).map(|_| Target::Other);
    }

    let (slug, number) = token.split_once('#')?;
    let mut parts = slug.split('/');
    let named = parts.next().is_some_and(|s| !s.is_empty())
        && parts.next().is_some_and(|s| !s.is_empty())
        && parts.next().is_none();

    (named && issue_number(number).is_some()).then_some(Target::Other)
}

/// The issue number `s` starts with: digits not run on into a word.
fn issue_number(s: &str) -> Option<u64> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    if s.as_bytes()
        .get(len)
        .is_some_and(|&next| next.is_ascii_alphanumeric() || next == b'_')
    {
        return None;
    }
    s[..len].parse().ok()
}

/// The fence a line (its leading blanks trimmed) opens: its character and length.
pub(crate) fn parse_opening_fence(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }

    let len = trimmed.bytes().take_while(|&b| b == first).count();
    if len < 3 {
        return None;
    }

    // CommonMark forbids backticks in a backtick fence's info string, so inline code like
    // ```` ```Closes #42``` ```` does not open a fenced block.
    if first == b'`' && trimmed[len..].contains('`') {
        return None;
    }

    Some((first, len))
}

/// Whether a line (its leading blanks trimmed) closes the fence `(fence_char, min_len)`.
pub(crate) fn is_closing_fence(trimmed: &str, (fence_char, min_len): (u8, usize)) -> bool {
    let len = trimmed.bytes().take_while(|&b| b == fence_char).count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

/// Where the code span opening at `start` ends, or past its backticks when none closes it.
pub(crate) fn skip_inline_code_span(bytes: &[u8], start: usize) -> usize {
    let ticks = bytes[start..].iter().take_while(|&&b| b == b'`').count();
    let mut j = start + ticks;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
            if run == ticks {
                return j + run;
            }
            j += run;
        } else {
            j += 1;
        }
    }

    start + ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    const J: char = JOINER;

    fn md(text: &str, keep: Option<u64>) -> String {
        defuse(text, keep, Markup::Markdown)
    }

    #[test]
    fn every_keyword_in_every_case_and_with_a_colon_is_broken() {
        for &keyword in KEYWORDS {
            let mut title = keyword.to_owned();
            title[..1].make_ascii_uppercase();
            for word in [keyword.to_owned(), keyword.to_ascii_uppercase(), title] {
                for sep in [" ", ": ", ":", "\t", "  "] {
                    let text = format!("See {word}{sep}#1 later");
                    let (first, rest) = word.split_at(1);
                    assert_eq!(
                        md(&text, Some(24)),
                        format!("See {first}{J}{rest}{sep}#1 later"),
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_reference_to_another_repository_or_an_issue_url_is_broken() {
        assert_eq!(
            md("Closes owner/repo#3.", Some(3)),
            format!("C{J}loses owner/repo#3.")
        );
        assert_eq!(
            md("fixes https://github.com/o/r/issues/4", Some(4)),
            format!("f{J}ixes https://github.com/o/r/issues/4")
        );
        assert_eq!(
            md("Resolved: http://ghe.example/o/r/issues/5#x", None),
            format!("R{J}esolved: http://ghe.example/o/r/issues/5#x")
        );
    }

    #[test]
    fn the_intended_issue_is_kept_and_only_it() {
        let body = "Closes #24\n\nWhoever fixes #1 should shorten it. Resolves #24: the fee.\n";
        assert_eq!(
            md(body, Some(24)),
            format!(
                "Closes #24\n\nWhoever f{J}ixes #1 should shorten it. Resolves #24: the fee.\n"
            )
        );
        assert_eq!(md("Fixes #240", Some(24)), format!("F{J}ixes #240"));
        // A PR meant to close nothing: every one goes.
        assert_eq!(md("Closes #24", None), format!("C{J}loses #24"));
    }

    #[test]
    fn a_keyword_that_names_no_issue_stays() {
        for text in [
            "fixed the lock",
            "Fixes #",
            "fixes#1",
            "prefixes #1",
            "fix_ #1",
            "closes #1a",
            "closes repo#1",
            "closes https://github.com/o/r/pull/7",
            "unfixed: #3",
        ] {
            assert_eq!(md(text, None), text);
        }
    }

    #[test]
    fn code_is_left_in_markdown_and_broken_in_a_commit_message() {
        let body = "Run `git commit -m \"fixes #1\"` then\n```sh\nfixes #2\n```\n~~~\nCloses #3\n~~~\nfixes #4\n";
        assert_eq!(
            md(body, None),
            format!(
                "Run `git commit -m \"fixes #1\"` then\n```sh\nfixes #2\n```\n~~~\nCloses #3\n~~~\nf{J}ixes #4\n"
            )
        );
        let plain = defuse(body, None, Markup::Plain);
        for (word, n) in [("fixes", 1), ("fixes", 2), ("Closes", 3), ("fixes", 4)] {
            let (first, rest) = word.split_at(1);
            assert!(plain.contains(&format!("{first}{J}{rest} #{n}")), "{plain}");
        }
        // Inline triple backticks open no block: what follows them still counts.
        assert_eq!(
            md("```Closes #63``` and closes #64", None),
            format!("```Closes #63``` and c{J}loses #64")
        );
    }

    #[test]
    fn code_spans_and_fences_end_where_commonmark_ends_them() {
        // A span holding a shorter run of backticks ends at the run as long as its own.
        assert_eq!(
            md("`` a`b `` fixes #1 ``fixes #2``", None),
            format!("`` a`b `` f{J}ixes #1 ``fixes #2``")
        );

        // A span ends after its closing backtick, not before it.
        assert_eq!(
            md("`x` fixes #1 `fixes #2`", None),
            format!("`x` f{J}ixes #1 `fixes #2`")
        );

        // A backtick that nothing closes is a backtick.
        assert_eq!(md("see `fixes #1", None), format!("see `f{J}ixes #1"));

        // Two backticks open no fence, four do, and a fence ends only on a bare run.
        assert_eq!(
            md("`` a `` fixes #1\nfixes #2\n", None),
            format!("`` a `` f{J}ixes #1\nf{J}ixes #2\n")
        );
        assert_eq!(
            md("````\nfixes #1\n````\nfixes #2", None),
            format!("````\nfixes #1\n````\nf{J}ixes #2")
        );
        assert_eq!(
            md("```\n``` fixes #1\n```\nfixes #2", None),
            format!("```\n``` fixes #1\n```\nf{J}ixes #2")
        );

        // A word that runs on from an underscore is no keyword.
        assert_eq!(md("_fixes #1", None), "_fixes #1");
    }

    #[test]
    fn an_escaped_backtick_opens_no_code_span() {
        assert_eq!(
            md("\\`fixes #1` and fixes #2", None),
            format!("\\`f{J}ixes #1` and f{J}ixes #2")
        );
        // An escaped backslash escapes nothing after it: the backtick opens a span.
        assert_eq!(
            md("\\\\`fixes #1` and fixes #2", None),
            format!("\\\\`fixes #1` and f{J}ixes #2")
        );
        // A backslash before a letter is a backslash.
        assert_eq!(md("\\fixes #1", None), format!("\\f{J}ixes #1"));
        // In a commit message a backslash is nothing special either.
        assert_eq!(
            defuse("\\`fixes #1`", None, Markup::Plain),
            format!("\\`f{J}ixes #1`")
        );
    }

    #[test]
    fn a_fence_indented_four_columns_is_no_fence() {
        // At the top level: indented code, after which the text is read as ever.
        assert_eq!(
            md("    ```\nfixes #1\n", None),
            format!("    ```\nf{J}ixes #1\n")
        );
        assert_eq!(
            md("\t```\nfixes #1\n", None),
            format!("\t```\nf{J}ixes #1\n")
        );
        // Three columns still open one, and inside it a fence indented four closes nothing.
        assert_eq!(
            md("   ```\nfixes #1\n    ```\nfixes #2\n```\nfixes #3", None),
            format!("   ```\nfixes #1\n    ```\nfixes #2\n```\nf{J}ixes #3")
        );
        assert_eq!(
            md("  \t```\nfixes #1\n", None),
            format!("  \t```\nf{J}ixes #1\n")
        );
    }

    #[test]
    fn defused_text_says_nothing_to_the_hub_and_reads_the_same() {
        let text = "Fixes #1, closes owner/repo#2, resolves https://github.com/owner/repo/issues/3";
        let repo = Some(("github.com", "owner/repo"));
        assert_eq!(crate::hub::closing_issue_numbers(text, repo), vec![1, 2, 3]);

        let defused = md(text, None);
        assert_eq!(
            crate::hub::closing_issue_numbers(&defused, repo),
            Vec::<u64>::new()
        );
        assert_eq!(defused.replace(J, ""), text);

        // Twice is once.
        assert_eq!(md(&defused, None), defused);
    }
}
