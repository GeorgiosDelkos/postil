//! Usage statistics for autodetected and custom coding agents.
//!
//! Combines three complementary sources:
//! - [`ledger`]: Postil's durable append-only ledger (`<config dir>/usage.jsonl`), recording
//!   every completed run across projects with its agent, model, token counts, cost, and
//!   duration so deleting notes never erases history;
//! - [`scanner`]: read-only background scan of local CLI session transcripts (`~/.claude`,
//!   `~/.codex`, `~/.grok`, `~/.gemini/antigravity-cli`), deduplicated against Postil's own
//!   worktrees so terminal and IDE runs appear alongside Postil runs;
//! - [`quota`]: on-demand background probes for live provider account quotas and rate-limit
//!   windows (`Claude`, `Codex`, `Antigravity`, and `Grok`, with graceful fallback for others),
//!   cached briefly in memory so an idle window does zero work.

pub(crate) mod ledger;
pub(crate) mod quota;
pub(crate) mod scanner;

use std::time::SystemTime;

/// Seconds since the Unix epoch, or `0` if the system clock precedes it.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The value of the hexadecimal digit `byte`, of either case; `None` for any other byte.
pub(crate) fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`) into Unix
/// seconds. Returns `None` on invalid input or dates before 1970-01-01.
pub(crate) fn parse_rfc3339_secs(input: &str) -> Option<u64> {
    let bytes = input.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
    {
        return None;
    }

    let parse_digits = |slice: &str| -> Option<u32> {
        slice
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| slice.parse().ok())
            .flatten()
    };
    let year = i64::from(parse_digits(input.get(0..4)?)?);
    let month = parse_digits(input.get(5..7)?)?;
    let day = parse_digits(input.get(8..10)?)?;
    let hour = parse_digits(input.get(11..13)?)?;
    let minute = parse_digits(input.get(14..16)?)?;
    let second = parse_digits(input.get(17..19)?)?;

    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = input.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && rest.as_bytes()[3] == b':' {
        let sign: i64 = match rest.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let off_h = parse_digits(rest.get(1..3)?)?;
        let off_m = parse_digits(rest.get(4..6)?)?;
        if off_h > 23 || off_m > 59 {
            return None;
        }
        sign * (i64::from(off_h) * 3600 + i64::from(off_m) * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - offset_secs;

    u64::try_from(secs).ok()
}

/// The number of days in `month` (1 to 12) of `year` in the Gregorian calendar.
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a Gregorian civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;

    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parses_utc_fractional_and_offsets() {
        assert_eq!(parse_rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_secs("2026-11-25T12:30:45Z"),
            Some(1_795_609_845)
        );
        assert_eq!(
            parse_rfc3339_secs("2026-11-25T14:30:45.123456+02:00"),
            Some(1_795_609_845)
        );
        assert_eq!(parse_rfc3339_secs("not-a-timestamp"), None);
    }

    /// Formats Unix seconds `secs`, shown at UTC offset `offset_mins`, as RFC 3339. Finds the
    /// date by searching with `days_from_civil`, so it shares no calendar code with the
    /// parser's `days_in_month`.
    fn format_rfc3339(secs: i64, offset_mins: i64, fraction: bool) -> String {
        let local = secs + offset_mins * 60;
        let days = local.div_euclid(86_400);
        let time = local.rem_euclid(86_400);

        let mut year = 1969;
        while days_from_civil(year + 1, 1, 1) <= days {
            year += 1;
        }

        let mut month = 1;
        while month < 12 && days_from_civil(year, month + 1, 1) <= days {
            month += 1;
        }

        let day = days - days_from_civil(year, month, 1) + 1;
        let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
        let sign = if offset_mins < 0 { '-' } else { '+' };
        let (off_h, off_m) = (offset_mins.abs() / 60, offset_mins.abs() % 60);
        let frac = if fraction { ".250" } else { "" };

        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{frac}\
             {sign}{off_h:02}:{off_m:02}"
        )
    }

    #[test]
    fn rfc3339_round_trips_a_spread_of_timestamps() {
        // A fixed linear congruential generator (Knuth's MMIX constants), so the spread is
        // the same on every run.
        let mut state: u64 = 0x5eed;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state >> 33
        };
        // 2100-01-01T00:00:00Z: past any reset time a provider reports today.
        let end = 4_102_444_800_u64;
        for case in 0..2_000 {
            let secs = i64::try_from(next() % end).unwrap();
            let offset_mins = i64::try_from(next() % (2 * 14 * 60 + 1)).unwrap() - 14 * 60;
            let offset_mins = if secs + offset_mins * 60 < 0 {
                0
            } else {
                offset_mins
            };
            let text = format_rfc3339(secs, offset_mins, case % 2 == 0);
            assert_eq!(
                parse_rfc3339_secs(&text),
                Some(u64::try_from(secs).unwrap()),
                "{text}"
            );
        }
    }

    #[test]
    fn rfc3339_rejects_a_day_past_the_end_of_its_month() {
        assert_eq!(parse_rfc3339_secs("2026-02-31T00:00:00Z"), None);
        // Every month end from 1970 to 2100, so leap years (2000, 2028) and century
        // non-leap years (2100) are covered.
        for year in 1970..2101 {
            for month in 1..=12 {
                let (next_year, next_month) = if month == 12 {
                    (year + 1, 1)
                } else {
                    (year, month + 1)
                };
                let length =
                    days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1);
                let last = format!("{year:04}-{month:02}-{length:02}T00:00:00Z");
                let past = format!("{year:04}-{month:02}-{:02}T00:00:00Z", length + 1);
                assert!(parse_rfc3339_secs(&last).is_some(), "{last}");
                assert_eq!(parse_rfc3339_secs(&past), None, "{past}");
            }
        }
    }

    #[test]
    fn rfc3339_refuses_each_malformed_field_and_takes_each_boundary() {
        for valid in [
            "2026-11-25t12:30:45z",
            "2026-12-31T23:59:60Z",
            "2026-11-25T12:30:45+23:59",
            "2026-11-25T12:30:45-00:30",
        ] {
            assert!(parse_rfc3339_secs(valid).is_some(), "{valid}");
        }
        for invalid in [
            "2026-11-25T12:30:4Z",
            "2026/11-25T12:30:45Z",
            "2026-11/25T12:30:45Z",
            "2026-11-25 12:30:45Z",
            "2026-11-25T12-30:45Z",
            "2026-11-25T12:30-45Z",
            "2026-00-25T12:30:45Z",
            "2026-13-25T12:30:45Z",
            "2026-11-00T12:30:45Z",
            "2026-11-25T24:30:45Z",
            "2026-11-25T12:60:45Z",
            "2026-11-25T12:30:61Z",
            "2026-11-25T12:30:45.Z",
            "2026-11-25T12:30:45",
            "2026-11-25T12:30:45ZZ",
            "2026-11-25T12:30:45*02:00",
            "2026-11-25T12:30:45+02-00",
            "2026-11-25T12:30:45+24:00",
            "2026-11-25T12:30:45+02:60",
        ] {
            assert_eq!(parse_rfc3339_secs(invalid), None, "{invalid}");
        }
        assert_eq!(
            parse_rfc3339_secs("1970-01-01T00:00:01+00:01"),
            None,
            "before 1970 in UTC"
        );
    }
}
