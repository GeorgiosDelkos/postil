//! Token-like text taken out of a command before Postil keeps it or shows it outside the run:
//! the call an agent ran without asking, in its run, the Activity feed, the events file and a
//! notification ([`tokens`]).

/// What a secret is replaced by.
const MASK: &str = "***";

/// The prefixes of tokens that name themselves, with the fewest characters that must follow
/// for one to count: GitHub's (`ghp_` and the rest, `github_pat_`), GitLab's (`glpat-` and
/// the others), the model vendors' API keys (`sk-`, `sk-ant-`, `sk-proj-`, Hugging Face's
/// `hf_`), Slack's (`xox?-`, `xapp-`), npm's (`npm_`), AWS access key ids (`AKIA`, `ASIA`),
/// Google's API keys (`AIza`) and Stripe's (`sk_live_`, `rk_live_`). `sk-` wants more, as
/// words such as `sk-learn` start with it.
const PREFIXES: [(&str, usize); 24] = [
    ("github_pat_", 8),
    ("ghp_", 8),
    ("gho_", 8),
    ("ghs_", 8),
    ("ghu_", 8),
    ("ghr_", 8),
    ("glpat-", 8),
    ("gldt-", 8),
    ("glrt-", 8),
    ("glptt-", 8),
    ("sk-", 16),
    ("hf_", 24),
    ("xoxb-", 8),
    ("xoxp-", 8),
    ("xoxa-", 8),
    ("xoxe-", 8),
    ("xoxs-", 8),
    ("xapp-", 8),
    ("npm_", 24),
    ("AKIA", 16),
    ("ASIA", 16),
    ("AIza", 24),
    ("sk_live_", 16),
    ("rk_live_", 16),
];

/// The longest name of a flag, a variable, a header or a key looked at ([`secret_at`]): a
/// longer run of name characters is none, so that a command of them (`a-a-a-…`) is read in
/// a time that grows with its length, not with its square.
const MAX_NAME: usize = 64;

/// The farthest back a `.netrc`'s `login` is looked for before its `password` ([`netrc`]).
const NETRC_LOOKBACK: usize = 256;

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
    if rest.starts_with("-----BEGIN ") {
        return private_key(text, at);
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
        .take(MAX_NAME + 1)
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .count();
    if name_len > MAX_NAME {
        return None;
    }
    let name = &rest[..name_len];
    let lower = name.to_ascii_lowercase();
    let after = at + name_len;
    if lower == "bearer" {
        return masked_value(text, after, Blanks::Needed, false)
            .map(|(end, value)| (end, format!("{name}{value}")));
    }
    if lower == "-u" || lower == "--user" {
        return user_password(text, at, name_len);
    }
    if lower == "password" && matches!(bytes.get(after), Some(b' ' | b'\t')) {
        return netrc(text, at, after);
    }
    if let Some(flag) = lower.strip_prefix("--") {
        // `--password-stdin` and `--token-file path` take no secret.
        let names_a_place = [
            "-stdin", "-file", "_file", "-path", "_path", "-env", "_env", "-dir",
        ]
        .iter()
        .any(|end| flag.ends_with(end));
        if !secret_name(flag) || names_a_place {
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
        Some(b':') if lower == "authorization" => authorization(text, value_at)
            .map(|(end, value)| (end, format!("{}{value}", &text[at..value_at]))),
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

/// Whether `name`, lowercase, names a secret ([`SECRET_NAMES`]); `tokens` counts them
/// (`--max-tokens 100`).
fn secret_name(name: &str) -> bool {
    let name = name.replace("tokens", "");
    SECRET_NAMES.iter().any(|word| name.contains(word))
}

/// A private key block at byte `at` of `text` (`-----BEGIN OPENSSH PRIVATE KEY-----`), as
/// `(end, replacement)`: its first line kept, the rest masked through its `-----END …-----`
/// line, or to the end of `text` when it has none.
fn private_key(text: &str, at: usize) -> Option<(usize, String)> {
    const CLOSE: &[u8] = b"PRIVATE KEY-----";
    // Its first line, of 80 bytes at most, so that many `-----BEGIN ` are read quickly.
    let window = &text.as_bytes()[at..text.len().min(at + 80)];
    let line = window.split(|byte| *byte == b'\n').next().unwrap_or(window);
    let close = line.windows(CLOSE.len()).position(|part| part == CLOSE)?;
    // Past ASCII it matched, so on a character's boundary.
    let body = at + close + CLOSE.len();
    if text[body..].starts_with(MASK) {
        return None;
    }
    let end = match text[body..].find("-----END ") {
        Some(found) => {
            let footer = body + found + "-----END ".len();
            text[footer..]
                .find("-----")
                .map_or(text.len(), |dashes| footer + dashes + "-----".len())
        }
        None => text.len(),
    };
    Some((end, format!("{}{MASK}", &text[at..body])))
}

/// The password of `-u user:password` or `--user=user:password` (curl's and others'), the flag
/// `name_len` bytes long at byte `at` of `text`: the user kept, the password masked. `None`
/// when the value holds no `:` (`sort -u file`).
fn user_password(text: &str, at: usize, name_len: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let mut start = at + name_len;
    if bytes.get(start) == Some(&b'=') {
        start += 1;
    } else {
        let blanks = text[start..]
            .bytes()
            .take_while(|byte| *byte == b' ' || *byte == b'\t')
            .count();
        if blanks == 0 {
            return None;
        }
        start += blanks;
    }
    let quote = matches!(bytes.get(start), Some(b'"' | b'\''));
    let value_at = start + usize::from(quote);
    let len = text[value_at..]
        .bytes()
        .take_while(|byte| !ends_value(*byte))
        .count();
    let value = &text[value_at..value_at + len];
    let colon = value.find(':')?;
    // A user and group (`docker run -u 1000:1000`) is no password.
    let ids = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if ids(&value[..colon]) && ids(&value[colon + 1..]) {
        return None;
    }
    let secret_at = value_at + colon + 1;
    let end = value_at + len;
    (end > secret_at).then(|| (end, format!("{}{MASK}", &text[at..secret_at])))
}

/// The password of a `.netrc` line (`machine h login me password x`), at the word `password`
/// at byte `at` of `text`, which ends at `after`: only where `login` comes shortly before it
/// on its line, as `password` alone is a common word (`grep -r password src/`).
fn netrc(text: &str, at: usize, after: usize) -> Option<(usize, String)> {
    let mut from = at.saturating_sub(NETRC_LOOKBACK);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let before = &text[from..at];
    let line = before.rsplit('\n').next().unwrap_or(before);
    if !line.split_whitespace().any(|word| word == "login") {
        return None;
    }
    masked_value(text, after, Blanks::Needed, false)
        .map(|(end, value)| (end, format!("{}{value}", &text[at..after])))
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
        while bytes
            .get(start)
            .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
        {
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
            masks(command, kept);
        }
    }

    /// `command` masked is `kept`, which masked again stays as it is.
    fn masks(command: &str, kept: &str) {
        assert_eq!(tokens(command), kept, "{command}");
        assert_eq!(tokens(kept), kept, "masking twice changes nothing: {kept}");
    }

    /// Secrets of other kinds: in a query, npm's, AWS's and Google's keys, a user's password,
    /// a `.netrc` line and a private key block.
    #[test]
    fn other_secrets_are_masked_too() {
        for (command, kept) in [
            (
                "curl 'https://x.dev/login?user=me&password=hunter2&next=/'",
                "curl 'https://x.dev/login?user=me&password=***&next=/'",
            ),
            (
                "npm config set //registry.npmjs.org/:_authToken=npm_abcdefghijklmnopqrstuvwxyz0123",
                "npm config set //registry.npmjs.org/:_authToken=***",
            ),
            (
                "echo npm_abcdefghijklmnopqrstuvwxyz0123 > .npmrc",
                "echo npm_*** > .npmrc",
            ),
            (
                "aws configure set aws_access_key_id AKIAIOSFODNN7EXAMPLE",
                "aws configure set aws_access_key_id AKIA***",
            ),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG aws s3 ls",
                "AWS_SECRET_ACCESS_KEY=*** aws s3 ls",
            ),
            (
                "curl 'https://maps.googleapis.com/x?key=AIzaSyA1234567890abcdefghijklmnop'",
                "curl 'https://maps.googleapis.com/x?key=AIza***'",
            ),
            (
                "curl -u me:hunter2 https://x.dev",
                "curl -u me:*** https://x.dev",
            ),
            (
                "curl --user=me:hunter2 https://x.dev",
                "curl --user=me:*** https://x.dev",
            ),
            (
                "printf 'machine github.com login me password hunter2\\n' > ~/.netrc",
                "printf 'machine github.com login me password ***' > ~/.netrc",
            ),
            (
                "printf '-----BEGIN OPENSSH PRIVATE KEY-----\\nb3BlbnNzaC1rZXk\\n-----END OPENSSH \
                 PRIVATE KEY-----\\n' > id",
                "printf '-----BEGIN OPENSSH PRIVATE KEY-----***\\n' > id",
            ),
            (
                "echo '-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nIBAAK' | ssh-add -",
                "echo '-----BEGIN RSA PRIVATE KEY-----***",
            ),
        ] {
            masks(command, kept);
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
            "grep -rn password src/",
            "llm --max-tokens 100 'hi'",
            "echo \"$P\" | docker login --password-stdin registry.io",
            "deploy --token-file ./secrets/t",
            "docker run -u 1000:1000 img",
            "sort -u names.txt",
            "git add -u",
            "openssl genpkey -out key.pem && echo -----BEGIN CERTIFICATE-----",
        ] {
            assert_eq!(tokens(command), command);
        }
    }

    /// A long command is read in a time that grows with its length: a run of name characters
    /// (`a-a-a-…`) is not read again from each of its words.
    #[test]
    fn a_long_command_is_read_at_once() {
        for text in [
            "a-".repeat(200_000),
            "--token ".repeat(50_000),
            "-----BEGIN ".repeat(50_000),
            "password ".repeat(50_000),
        ] {
            let started = std::time::Instant::now();
            let _ = tokens(&text);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{:?} for {}…",
                started.elapsed(),
                &text[..20]
            );
        }
    }
}
