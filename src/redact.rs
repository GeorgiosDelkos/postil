//! Token-like text taken out of a command before Postil keeps it or shows it outside the run:
//! the call an agent ran without asking, in its run, the Activity feed, the events file and a
//! notification ([`tokens`]).

/// What a secret is replaced by.
const MASK: &str = "***";

/// The prefixes of tokens that name themselves, with the fewest characters that must follow
/// for one to count: GitHub's (`ghp_` and the rest, `github_pat_`), GitLab's (`glpat-`),
/// OpenAI's and Anthropic's (`sk-`, `sk-ant-`, `sk-proj-`) and Slack's (`xox?-`). `sk-` wants
/// more, as words such as `sk-learn` start with it.
const PREFIXES: [(&str, usize); 11] = [
    ("github_pat_", 8),
    ("ghp_", 8),
    ("gho_", 8),
    ("ghs_", 8),
    ("ghu_", 8),
    ("ghr_", 8),
    ("glpat-", 8),
    ("sk-", 16),
    ("xoxb-", 8),
    ("xoxp-", 8),
    ("xoxa-", 8),
];

/// The words that make a flag (`--token`), a variable (`GITHUB_TOKEN=`), a header
/// (`PRIVATE-TOKEN:`) or a JSON key (`"password":`) name a secret, lowercase.
const SECRET_NAMES: [&str; 12] = [
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "api-key",
    "apikey",
    "access_key",
    "access-key",
    "private_key",
    "private-key",
    "credential",
];

/// `text`, a command, with what looks like a secret in it replaced by `***`: a token that
/// names itself ([`PREFIXES`], its prefix kept), what follows `Bearer`, an `Authorization:`
/// header's credentials (its scheme kept), the value of a flag, a variable, a header or a JSON
/// key whose name says it is a secret ([`SECRET_NAMES`]: `--token x`, `--password=x`,
/// `GITHUB_TOKEN=x`, `x-access-token:x`), and a URL's user information
/// (`https://***@github.com`). The rest stays, so the command still says what ran.
pub(crate) fn tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if let Some((end, replaced)) = secret_at(text, at) {
            out.push_str(&replaced);
            at = end;
        } else {
            let next = text[at..].chars().next().expect("not at the end");
            out.push(next);
            at += next.len_utf8();
        }
    }
    out
}

/// The secret that starts at byte `at` of `text`: where it ends, and what replaces all of
/// `text[at..end]`.
fn secret_at(text: &str, at: usize) -> Option<(usize, String)> {
    let rest = &text[at..];
    if rest.starts_with("://") {
        return userinfo(text, at + 3).map(|end| (end, format!("://{MASK}@")));
    }
    let bytes = text.as_bytes();
    let starts_word = at == 0 || !word_byte(bytes[at - 1]);
    if !starts_word || (!word_byte(bytes[at]) && bytes[at] != b'-') {
        return None;
    }
    for (prefix, least) in PREFIXES {
        if let Some(after) = rest.strip_prefix(prefix) {
            let run = after
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                .count();
            if run >= least {
                return Some((at + prefix.len() + run, format!("{prefix}{MASK}")));
            }
        }
    }
    let name_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .count();
    let name = &rest[..name_len];
    let lower = name.to_ascii_lowercase();
    let after = at + name_len;
    if lower == "bearer" {
        return masked_value(text, after, Blanks::Needed, false)
            .map(|(end, value)| (end, format!("{name}{value}")));
    }
    if let Some(flag) = lower.strip_prefix("--") {
        if !secret_name(flag) {
            return None;
        }
        return match bytes.get(after) {
            Some(b'=') => masked_value(text, after + 1, Blanks::None, false)
                .map(|(end, value)| (end, format!("{name}={value}"))),
            _ => masked_value(text, after, Blanks::Needed, true)
                .map(|(end, value)| (end, format!("{name}{value}"))),
        };
    }
    if name.is_empty() || name.starts_with('-') {
        return None;
    }
    // A JSON key's closing quote may stand between the name and its `:`.
    let quote = usize::from(matches!(bytes.get(after), Some(b'"' | b'\'')));
    let separator = bytes.get(after + quote).copied();
    let value_at = after + quote + 1;
    match separator {
        Some(b':') if lower == "authorization" => {
            authorization(text, value_at).map(|(end, value)| {
                (end, format!("{}{value}", &text[at..value_at]))
            })
        }
        Some(b':' | b'=') if secret_name(&lower) => {
            let blanks = if separator == Some(b':') {
                Blanks::Allowed
            } else {
                Blanks::None
            };
            masked_value(text, value_at, blanks, false)
                .map(|(end, value)| (end, format!("{}{value}", &text[at..value_at])))
        }
        _ => None,
    }
}

/// Whether `byte` is part of a word: a letter, a digit or `_`.
fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `name`, lowercase, names a secret ([`SECRET_NAMES`]).
fn secret_name(name: &str) -> bool {
    SECRET_NAMES.iter().any(|word| name.contains(word))
}

/// Whether `byte` ends a value that is not quoted.
fn ends_value(byte: u8) -> bool {
    byte.is_ascii_whitespace() || b"'\";|&<>(),`".contains(&byte)
}

/// Whether blanks may, or must, come before a value ([`masked_value`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blanks {
    /// The value starts at once: `--password=x`, `TOKEN=x`.
    None,
    /// After blanks or none: `"password": "x"`, `x-access-token:x`.
    Allowed,
    /// After at least one: `--token x`, `Bearer x`.
    Needed,
}

/// The value at byte `at` of `text`, after the blanks `blanks` lets come first, as
/// `(end, replacement)`: the blanks, then the value masked, a quoted one with its quotes kept.
/// `None` for no value, and, when `not_a_flag`, for one that is another flag.
fn masked_value(
    text: &str,
    at: usize,
    blanks: Blanks,
    not_a_flag: bool,
) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let mut start = at;
    if blanks != Blanks::None {
        while bytes.get(start).is_some_and(|byte| *byte == b' ' || *byte == b'\t') {
            start += 1;
        }
        if blanks == Blanks::Needed && start == at {
            return None;
        }
    }
    let blanks = &text[at..start];
    match bytes.get(start).copied()? {
        quote @ (b'"' | b'\'') => {
            let inner = text[start + 1..].find(char::from(quote))?;
            (inner > 0).then(|| {
                let end = start + 1 + inner + 1;
                let quote = char::from(quote);
                (end, format!("{blanks}{quote}{MASK}{quote}"))
            })
        }
        b'-' if not_a_flag => None,
        _ => {
            let len = text[start..]
                .bytes()
                .take_while(|byte| !ends_value(*byte))
                .count();
            (len > 0).then(|| (start + len, format!("{blanks}{MASK}")))
        }
    }
}

/// An `Authorization:` header's credentials at byte `at` of `text`, after its `:`: the scheme
/// (`Bearer`, `token`, `Basic`) kept and what follows it masked, or the whole value masked
/// when it has no scheme.
fn authorization(text: &str, at: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let mut start = at;
    while bytes.get(start).is_some_and(|byte| *byte == b' ') {
        start += 1;
    }
    let scheme = text[start..]
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .count();
    let after_scheme = start + scheme;
    if scheme > 0
        && let Some((end, value)) = masked_value(text, after_scheme, Blanks::Needed, false)
    {
        return Some((end, format!("{}{value}", &text[at..after_scheme])));
    }
    masked_value(text, start, Blanks::None, false)
        .map(|(end, value)| (end, format!("{}{value}", &text[at..start])))
}

/// Where the user information of the URL whose authority starts at byte `at` of `text` ends,
/// past its `@`; `None` for a URL with none.
fn userinfo(text: &str, at: usize) -> Option<usize> {
    let authority = text[at..]
        .bytes()
        .take_while(|byte| !byte.is_ascii_whitespace() && !b"/?#'\"`".contains(byte))
        .count();
    let at_sign = text[at..at + authority].rfind('@')?;
    (at_sign > 0).then_some(at + at_sign + 1)
}

#[cfg(test)]
mod tests {
    use super::tokens;

    /// Each kind of secret is masked, and the command around it stays.
    #[test]
    fn token_like_text_is_masked_and_the_command_stays() {
        for (command, kept) in [
            (
                "git push https://x-access-token:ghs_abcdefghij0123456789@github.com/o/r.git",
                "git push https://***@github.com/o/r.git",
            ),
            (
                "GITHUB_TOKEN=ghp_abcdefghijklmnop0123 gh pr merge 3",
                "GITHUB_TOKEN=*** gh pr merge 3",
            ),
            (
                "echo github_pat_11ABCDEFG0123456789_abcdef | gh auth login --with-token",
                "echo github_pat_*** | gh auth login --with-token",
            ),
            (
                "gh api -H 'Authorization: token gho_0123456789abcdef' /user",
                "gh api -H 'Authorization: token ***' /user",
            ),
            (
                "curl -H \"Authorization: Bearer eyJhbGciOi.x.y\" https://api.example.com",
                "curl -H \"Authorization: Bearer ***\" https://api.example.com",
            ),
            (
                "curl -H 'PRIVATE-TOKEN: glpat-abcdefghij123456' https://gitlab.com/api",
                "curl -H 'PRIVATE-TOKEN: ***' https://gitlab.com/api",
            ),
            (
                "curl --header 'X-Api-Key: abc123' https://x.dev",
                "curl --header 'X-Api-Key: ***' https://x.dev",
            ),
            (
                "deploy --token abc123 --password=hunter2 --verbose",
                "deploy --token *** --password=*** --verbose",
            ),
            (
                "deploy --api-key \"two words\" now",
                "deploy --api-key \"***\" now",
            ),
            (
                "OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx python run.py",
                "OPENAI_API_KEY=*** python run.py",
            ),
            (
                "python run.py sk-ant-api03-abcdefghijklmnopqrstuvwx",
                "python run.py sk-***",
            ),
            (
                "git remote add o https://me:pa55@example.com/r.git",
                "git remote add o https://***@example.com/r.git",
            ),
            (
                "git clone https://ghp_abcdefghij0123456789@github.com/o/r",
                "git clone https://***@github.com/o/r",
            ),
            (
                "curl -d '{\"password\": \"s3cret\"}' https://x.dev/login",
                "curl -d '{\"password\": \"***\"}' https://x.dev/login",
            ),
            (
                "curl -d '{\"token\":\"abc\"}' https://x.dev",
                "curl -d '{\"token\":\"***\"}' https://x.dev",
            ),
            (
                "git -c http.extraheader='x-access-token:abc123' fetch",
                "git -c http.extraheader='x-access-token:***' fetch",
            ),
        ] {
            assert_eq!(tokens(command), kept, "{command}");
            assert_eq!(tokens(kept), kept, "masking twice changes nothing: {kept}");
        }
    }

    /// Commands with no secret, or with words that only look like one in part, are left as
    /// they are.
    #[test]
    fn a_command_with_no_secret_is_left_alone() {
        for command in [
            "git push origin main",
            "pip install sk-learn && gh auth token",
            "gh pr merge 12 --squash --delete-branch",
            "cargo test --token-free -- --nocapture",
            "rm -rf target/ghp_cache",
            "echo token count: 3 — done",
            "git clone https://github.com/o/r.git",
            "task-runner --tokens",
            "grep -r 'password' src/",
        ] {
            assert_eq!(tokens(command), command);
        }
    }
}
