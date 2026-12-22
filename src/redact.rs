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

/// The farthest back a MySQL client's name is looked for before its `-p` ([`mysql_password`]).
const MYSQL_LOOKBACK: usize = 256;

/// The shortest run of base64 that is decoded to look for a secret in it ([`base64_run`]): the
/// encoding of the shortest token [`PREFIXES`] counts (`ghp_` and 8 more, 12 bytes).
const MIN_BASE64: usize = 16;

/// The longest run of base64 or of a URL's escapes decoded ([`encoded`]): a longer one is left
/// as it is, so that a command of megabytes is not decoded whole.
const MAX_DECODED: usize = 64 * 1024;

/// The longest run of base64 with a URL's escapes in it that is read as one
/// ([`escaped_base64_run`]): room for a long token, and little enough that many such runs, each
/// read again from the next, take a time that grows with their length.
const MAX_ESCAPED_BASE64: usize = 4096;

/// The length of an AWS secret access key, which names itself by no prefix ([`aws_secret`]).
const AWS_SECRET_LEN: usize = 40;

/// The words that make a flag (`--token`), a variable (`GITHUB_TOKEN=`), a header
/// (`PRIVATE-TOKEN:`) or a JSON key (`"password":`) name a secret, lowercase.
const SECRET_NAMES: [&str; 13] = [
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
    "mysql_pwd",
];

/// `text`, a command, with what looks like a secret in it replaced by `***`: a token that
/// names itself ([`PREFIXES`], its prefix kept), what follows `Bearer`, an `Authorization:`
/// header's credentials (its scheme kept), the value of a flag, a variable, a header or a JSON
/// key whose name says it is a secret ([`SECRET_NAMES`]: `--token x`, `--password=x`,
/// `GITHUB_TOKEN=x`, `x-access-token:x`), a MySQL client's `-px`, an AWS secret access key, a
/// URL's user information (`https://***@github.com`), and any of these encoded in base64 or in
/// a URL's escapes ([`encoded`]). The rest stays, so the command still says what ran.
pub(crate) fn tokens(text: &str) -> String {
    masked(text, Decode::All)
}

/// Which encoded secrets are looked for ([`encoded`]): less in a text that was decoded, so that
/// a command is read in a time that grows with its length.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Decode {
    /// Those in base64 and in a URL's escapes: a command as it is.
    All,
    /// Those in base64: a word of a URL's escapes, before and after they are decoded.
    Base64,
    /// None: what base64 decoded to.
    Nothing,
}

/// `text` with its secrets masked, as [`tokens`] says; those encoded as `decode` says.
fn masked(text: &str, decode: Decode) -> String {
    masked_part(text, 0, text.len(), decode).1
}

/// `text` from byte `start` to `end` with its secrets masked, and where it was read to: past
/// `end` when a secret that starts before it ends after it (`password='x'`, whose quote ends
/// a word).
fn masked_part(text: &str, start: usize, end: usize, decode: Decode) -> (usize, String) {
    let mut out = String::with_capacity(end - start);
    let mut at = start;
    while at < end {
        if let Some((end, replaced)) = secret_at(text, at, decode) {
            out.push_str(&replaced);
            at = end;
        } else {
            let next = text[at..].chars().next().expect("not at the end");
            out.push(next);
            at += next.len_utf8();
        }
    }

    (at, out)
}

/// The secret that starts at byte `at` of `text`: where it ends, and what replaces all of
/// `text[at..end]`. One encoded ([`encoded`]) as `decode` says.
fn secret_at(text: &str, at: usize, decode: Decode) -> Option<(usize, String)> {
    if let Some(found) = encoded(text, at, decode) {
        return Some(found);
    }

    if let Some(end) = aws_secret(text, at) {
        return Some((end, MASK.to_owned()));
    }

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

    if rest.starts_with("-p")
        && let Some(found) = mysql_password(text, at)
    {
        return Some(found);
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

/// The password a MySQL or MariaDB client takes joined to its `-p` (`mysql -uroot -phunter2`),
/// at byte `at` of `text`: the `-p` kept, the rest masked. Only where the command's name, in
/// the same part of the line, names such a client, as `-p` with a value joined to it is
/// common elsewhere (`cargo test -ppostil`, `mkdir -pv`).
fn mysql_password(text: &str, at: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    if bytes.get(at + 2).is_none_or(u8::is_ascii_whitespace) {
        return None;
    }

    let mut from = at.saturating_sub(MYSQL_LOOKBACK);
    while !text.is_char_boundary(from) {
        from += 1;
    }

    let before = &text[from..at];
    let command = before
        .bytes()
        .rposition(|byte| b"\n;|&(`".contains(&byte))
        .map_or(before, |separator| &before[separator + 1..]);
    if !command.contains("mysql") && !command.contains("mariadb") {
        return None;
    }

    let client = command.split_whitespace().any(|word| {
        let word = word.trim_start_matches(['\'', '"']);
        let name = word.rsplit('/').next().unwrap_or(word);
        name.starts_with("mysql") || name.starts_with("mariadb")
    });
    if !client {
        return None;
    }

    masked_value(text, at + 2, Blanks::None, false).map(|(end, value)| (end, format!("-p{value}")))
}

/// Whether `byte` may be part of a run of base64, in either alphabet, its padding aside.
fn base64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_')
}

/// Where the AWS secret access key at byte `at` of `text` ends: a run of exactly
/// [`AWS_SECRET_LEN`] letters, digits, `+` and `/` with a capital, a small letter and a
/// digit in it, and nothing such, nor `-`, `_`, `.` or `=`, on either side. A commit's hash
/// (no capital) is none, nor is a longer run; a path of that length with no dot or dash in it
/// would be one.
fn aws_secret(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let left_joined = |byte: u8| base64_byte(byte) || byte == b'.';
    let right_joined = |byte: u8| base64_byte(byte) || matches!(byte, b'.' | b'=');

    if at > 0 && left_joined(bytes[at - 1]) {
        return None;
    }

    let end = at + AWS_SECRET_LEN;
    let run = bytes.get(at..end)?;
    let mixed = run.iter().any(u8::is_ascii_uppercase)
        && run.iter().any(u8::is_ascii_lowercase)
        && run.iter().any(u8::is_ascii_digit);

    let alphabet = run
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'));

    (alphabet && mixed && !bytes.get(end).is_some_and(|byte| right_joined(*byte))).then_some(end)
}

/// A secret encoded at byte `at` of `text`, where a run starts: in base64 ([`base64_run`]),
/// the whole run masked, or in a URL's escapes (`ghp%5Fabc`, `password%3Dx`), the run
/// replaced by its decoded text with its secrets masked, or left in its escapes when only its
/// plain text holds one. One layer of escapes is decoded, of a run of up to [`MAX_DECODED`]
/// bytes, and base64 is looked for before and after that. `decode` says which of the two count.
fn encoded(text: &str, at: usize, decode: Decode) -> Option<(usize, String)> {
    if decode == Decode::Nothing {
        return None;
    }

    let bytes = text.as_bytes();
    let previous = at.checked_sub(1).map(|before| bytes[before]);
    if previous.is_none_or(|byte| !base64_byte(byte))
        && let Some(end) = escaped_base64_run(text, at)
    {
        return Some((end, MASK.to_owned()));
    }

    if decode == Decode::Base64 || previous.is_some_and(|byte| !ends_value(byte)) {
        return None;
    }

    // A private key's block ends in the middle of a word, whose rest is read as one too.
    let (mut end, mut kept) = escaped_word(text, at)?;
    while let Some((next, more)) = escaped_word(text, end) {
        end = next;
        kept.push_str(&more);
    }

    Some((end, kept))
}

/// The word at byte `at` of `text`, when it has a URL's escapes and a secret, as [`encoded`]
/// says: where it, or a secret that goes on after it, ends, and what replaces it.
fn escaped_word(text: &str, at: usize) -> Option<(usize, String)> {
    let len = text[at..]
        .bytes()
        .take_while(|byte| !ends_value(*byte))
        .count();
    let run = &text[at..at + len];
    if len > MAX_DECODED || !has_escape(run) {
        return None;
    }

    let decoded = percent_decoded(run);
    if masked(&decoded, Decode::Base64) == decoded {
        return None;
    }

    // Masked as it stands first: an escape inside a value (`password=a%26b`) would end the
    // value once decoded. What is left is then decoded, as it may hold another secret. Read in
    // `text`, as the last secret of the run may end after it.
    let (mut end, direct) = masked_part(text, at, at + len, Decode::Base64);
    let decoded = percent_decoded(&direct);
    let replaced = masked(&decoded, Decode::Base64);
    let mut kept = if replaced == decoded {
        direct
    } else {
        replaced
    };

    // What the last secret took past the run may be another's flag or opening quote
    // (`password=' --token 'x'`): that one is masked with it.
    let reach = secrets_end(text, at + len, end);
    if reach > end {
        end = reach;
        if !kept.ends_with(MASK) {
            kept.push_str(MASK);
        }
    }

    Some((end, kept))
}

/// Where the secrets that start in bytes `from` to `end` of `text` end: `end`, or later when
/// one goes on after it. Those encoded are not looked for.
fn secrets_end(text: &str, from: usize, end: usize) -> usize {
    let mut at = from;
    let mut reach = end;
    while at < reach {
        if let Some((end, _)) = secret_at(text, at, Decode::Nothing) {
            reach = reach.max(end);
            at = end;
        } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }

    reach
}

/// As [`base64_run`], for a run whose `+`, `/` or `=` may be in a URL's escapes: without them it
/// ends at the first, and its rest would stay in the text. The longer run counts only when a
/// value may end where it does and it takes in no part of another secret (`…%2DPRIVATE-KEY:x`,
/// whose name is base64 too).
fn escaped_base64_run(text: &str, at: usize) -> Option<usize> {
    let end = base64_run(text, at)?;
    if text.as_bytes().get(end) != Some(&b'%') {
        return Some(end);
    }

    let mut run = String::new();
    let mut whole = at;
    while run.len() < MAX_ESCAPED_BASE64
        && let Some((byte, len)) = url_byte(text.as_bytes(), whole)
        && (byte == b'=' || (base64_byte(byte) && !run.ends_with('=')))
    {
        run.push(char::from(byte));
        whole += len;
    }

    let ends = url_byte(text.as_bytes(), whole)
        .is_none_or(|(byte, _)| ends_value(byte) || matches!(byte, b'?' | b'#'));
    let longer = whole > end
        && ends
        && base64_run(&run, 0) == Some(run.len())
        && secrets_end(text, end, whole) == whole;

    Some(if longer { whole } else { end })
}

/// Where the run of base64 at byte `at` of `text` ends, its padding included, when it holds a
/// secret: at least [`MIN_BASE64`] characters of one alphabet, standard or URL-safe, whose
/// decoded bytes are text in which [`masked`] finds a secret.
fn base64_run(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let len = bytes[at..]
        .iter()
        .take_while(|byte| base64_byte(**byte))
        .count();
    if !(MIN_BASE64..=MAX_DECODED).contains(&len) {
        return None;
    }

    let padding = bytes[at + len..]
        .iter()
        .take(2)
        .take_while(|byte| **byte == b'=')
        .count();
    let end = at + len + padding;
    if bytes
        .get(end)
        .is_some_and(|byte| base64_byte(*byte) || *byte == b'=')
    {
        return None;
    }

    let decoded = base64_decoded(&bytes[at..at + len])?;
    let decoded = String::from_utf8(decoded).ok()?;

    (masked(&decoded, Decode::Nothing) != decoded).then_some(end)
}

/// The bytes `run` encodes in base64, without its padding: in the standard alphabet or the
/// URL-safe one, not both; `None` for a run that is neither.
fn base64_decoded(run: &[u8]) -> Option<Vec<u8>> {
    let standard = run.iter().any(|byte| matches!(byte, b'+' | b'/'));
    let url_safe = run.iter().any(|byte| matches!(byte, b'-' | b'_'));
    if (standard && url_safe) || run.len() % 4 == 1 {
        return None;
    }

    let value = |byte: u8| -> Option<u32> {
        Some(u32::from(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        }))
    };

    let mut out = Vec::with_capacity(run.len() * 3 / 4);
    for chunk in run.chunks(4) {
        let mut bits = 0u32;
        for byte in chunk {
            bits = bits << 6 | value(*byte)?;
        }

        bits <<= 6 * (4 - chunk.len());

        let [_, first, second, third] = bits.to_be_bytes();
        out.extend_from_slice(&[first, second, third][..chunk.len() - 1]);
    }

    Some(out)
}

/// Whether `run` holds a URL's escape: `%` and two hexadecimal digits.
fn has_escape(run: &str) -> bool {
    run.as_bytes()
        .windows(3)
        .any(|part| part[0] == b'%' && part[1].is_ascii_hexdigit() && part[2].is_ascii_hexdigit())
}

/// The byte at `at` of a URL's `bytes` and its length there: 3 for one in an escape (`%2F`),
/// which is decoded. `None` at the end.
fn url_byte(bytes: &[u8], at: usize) -> Option<(u8, usize)> {
    let byte = *bytes.get(at)?;
    let escaped = bytes
        .get(at + 1..at + 3)
        .filter(|digits| byte == b'%' && digits.iter().all(u8::is_ascii_hexdigit))
        .and_then(|digits| std::str::from_utf8(digits).ok())
        .and_then(|digits| u8::from_str_radix(digits, 16).ok());

    Some(escaped.map_or((byte, 1), |decoded| (decoded, 3)))
}

/// `run` with its URL escapes decoded (`+` left as it is), bytes that are no UTF-8 replaced.
fn percent_decoded(run: &str) -> String {
    let mut out = Vec::with_capacity(run.len());
    let mut at = 0;
    while let Some((byte, len)) = url_byte(run.as_bytes(), at) {
        out.push(byte);
        at += len;
    }

    String::from_utf8_lossy(&out).into_owned()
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

    /// Secrets with no telling name or prefix of their own: a MySQL client's `-p`, a bare AWS
    /// secret access key, and a secret encoded in base64 or in a URL's escapes.
    #[test]
    fn secrets_without_a_name_or_encoded_are_masked() {
        for (command, kept) in [
            (
                "mysql -uroot -phunter2 -h db app < dump.sql",
                "mysql -uroot -p*** -h db app < dump.sql",
            ),
            (
                "/usr/local/bin/mysqldump -p'two words' app > a.sql",
                "/usr/local/bin/mysqldump -p'***' app > a.sql",
            ),
            ("cd x && mariadb -pS3cret! app", "cd x && mariadb -p*** app"),
            ("MYSQL_PWD=hunter2 mysql app", "MYSQL_PWD=*** mysql app"),
            (
                "aws configure set aws_secret_access_key wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                "aws configure set aws_secret_access_key ***",
            ),
            (
                "echo Z2hwX2FiY2RlZmdoaWprbG1ub3AwMTIz | base64 -d > t",
                "echo *** | base64 -d > t",
            ),
            (
                "curl -d 'data=eyJ0b2tlbiI6InMzY3IzdC12YWx1ZSJ9' https://x.dev",
                "curl -d 'data=***' https://x.dev",
            ),
            (
                "printf R0lUSFVCX1RPS0VOPWFiYzEyMwo= | base64 -D",
                "printf *** | base64 -D",
            ),
            (
                "curl 'https://x.dev/login?next=%2Fhome%3Fpassword%3Dhunter2'",
                "curl 'https://x.dev/login?next=/home?password=***'",
            ),
            (
                "curl https://x.dev/?t=ghp%5Fabcdefghij0123456789",
                "curl https://x.dev/?t=ghp_***",
            ),
            (
                "git clone https://me%40x.dev:pa%2455@example.com/r.git",
                "git clone https://***@example.com/r.git",
            ),
            (
                "curl 'https://x.dev/login?password=foo%20bar'",
                "curl 'https://x.dev/login?password=***'",
            ),
            (
                "curl 'https://x.dev/login?password=a%26b'",
                "curl 'https://x.dev/login?password=***'",
            ),
            // One in plain text beside one in escapes: both are masked.
            (
                "curl https://x.dev/?q=ghp_abcdefgh12%20password%3Dhunter2",
                "curl https://x.dev/?q=ghp_*** password=***",
            ),
            // One in base64 beside both a secret in plain text and an escape, and one whose
            // base64 is itself in escapes (`password=???hunter2`).
            (
                "curl https://x.dev/ghp_abcdefgh12:cGFzc3dvcmQ9aHVudGVyMg==?q=a%20b",
                "curl https://x.dev/ghp_***:***?q=a%20b",
            ),
            (
                "curl https://x.dev/?q=cGFzc3dvcmQ9Pz8%2FaHVudGVyMg%3D%3D",
                "curl https://x.dev/?q=***",
            ),
            (
                "curl https://x.dev/?q=cGFzc3dvcmQ9YWJjPz8%2FaHVudGVyMg%3D%3D",
                "curl https://x.dev/?q=***",
            ),
            // What follows an escape beside base64 is a name, not more of it.
            (
                "curl https://x.dev/?q=cGFzc3dvcmQ9aHVudGVyMQ%3D%3D--token=hunter2",
                "curl https://x.dev/?q=***%3D%3D--token=***",
            ),
            // One whose value goes on after the word of another, one in base64 or in plain text.
            (
                "curl -d q=cGFzc3dvcmQ9aHVudGVyMQ==%20password='hunter2' x",
                "curl -d q=***%20password='***' x",
            ),
            (
                "curl -d q=ghp_abcdefgh12%20password='hunter2' x",
                "curl -d q=ghp_***%20password='***' x",
            ),
            (
                "x ?a=cGFzc3dvcmQ9aHVudGVyMQ==%0A-----BEGIN PRIVATE KEY-----\nMIIE\n\
                 -----END PRIVATE KEY----- y",
                "x ?a=***%0A-----BEGIN PRIVATE KEY-----*** y",
            ),
            // The escapes beside a secret in plain text stay when they hide none.
            (
                "curl https://x.dev/?q=ghp_abcdefgh12%20ok",
                "curl https://x.dev/?q=ghp_***%20ok",
            ),
            ("KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "KEY=***"),
            ("bash -c 'mysql -phunter2 app'", "bash -c 'mysql -p*** app'"),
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
            "mkdir -pv a/b && cargo test -ppostil",
            "mysql -p app",
            "git checkout 0123456789abcdef0123456789abcdef01234567",
            "echo anVzdCBzb21lIHBsYWluIHRleHQgaGVyZQ== | base64 -d",
            "curl 'https://x.dev/search?q=a%20b%2Fc'",
            "ls src/components/Button/index.test.tsx",
        ] {
            assert_eq!(tokens(command), command);
        }
    }

    #[test]
    fn an_encoded_secret_never_hides_the_name_of_the_next_one() {
        for (command, masked) in [
            // What a value takes past its word may be the flag or the quote of another secret.
            (
                "curl 'https://x.dev/ghp_abcdefgh12%20ok?password=' --token 'hunter2'",
                "curl 'https://x.dev/ghp_***%20ok?password='***'***",
            ),
            (
                "curl -d q=ghp_abcdefgh12%20ok:Bearer --token hunter2 x",
                "curl -d q=ghp_***%20ok:Bearer *** x",
            ),
            // A private key's block ends in a word whose escapes may hold another secret.
            (
                "x 'n=ghp_abcdefgh12%0A-----BEGIN PRIVATE KEY-----\nMIIE\n\
                 -----END PRIVATE KEY-----%0Atoken%3Dhunter2' y",
                "x 'n=ghp_***%0A-----BEGIN PRIVATE KEY-----***\ntoken=***' y",
            ),
            // A name after an escape beside base64 may read as more base64.
            (
                "curl https://x.dev/?q=cGFzc3dvcmQ9aHVudGVyMjI%2DPRIVATE-KEY:hunter2",
                "curl https://x.dev/?q=***%2DPRIVATE-KEY:***",
            ),
            (
                "x q=cGFzc3dvcmQ9aHVudGVyMjI%2FaCREDENTIAL='Zq9!x7' y",
                "x q=***%2FaCREDENTIAL='***' y",
            ),
        ] {
            assert_eq!(tokens(command), masked, "{command}");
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
            format!("mysql {}", "-pa ".repeat(50_000)),
            "%41".repeat(200_000),
            "QUFB".repeat(100_000),
            "a/".repeat(200_000),
            format!("q={}", "cGFzc3dvcmQ9aHVudGVyMg%%".repeat(40_000)),
            format!("q={}", "cGFzc3dvcmQ9aHVudGVyMjIy%2F".repeat(40_000)),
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
