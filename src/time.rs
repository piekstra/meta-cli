//! Times: Meta writes `2027-01-05T18:00:00+0000` (no colon in the offset);
//! the family prints RFC 3339 in UTC.

use jiff::Timestamp;
use pk_cli_core::CliError;

/// A time as Meta writes it, or as RFC 3339, in UTC as RFC 3339. `None` for
/// anything else: a time that does not read is left out, never guessed.
pub fn rfc3339(meta: &str) -> Option<String> {
    parse(meta).map(|t| t.to_string())
}

/// A time Meta sends as Unix seconds or as text: a Page post's
/// `scheduled_publish_time` is a number, a video's is text.
pub fn either(v: &serde_json::Value) -> Option<Timestamp> {
    match v.as_i64() {
        Some(secs) => Timestamp::from_second(secs).ok(),
        None => v.as_str().and_then(parse),
    }
}

fn parse(s: &str) -> Option<Timestamp> {
    let s = s.trim();
    s.parse::<Timestamp>().ok().or_else(|| {
        jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%z", s)
            .ok()?
            .to_timestamp()
            .ok()
    })
}

/// Unix seconds as RFC 3339 in UTC.
pub fn from_unix(secs: u64) -> String {
    Timestamp::from_second(secs as i64)
        .map(|t| t.to_string())
        .unwrap_or_default()
}

/// `--publish-at` or `--at`: RFC 3339 with an offset, as Unix seconds.
pub fn parse_publish_at(flag: &str, s: &str) -> Result<u64, CliError> {
    let t: Timestamp = s.trim().parse().map_err(|_| {
        CliError::Usage(format!(
            "--{flag} `{}` is not an RFC 3339 time with an offset (2027-01-05T18:00:00-05:00)",
            crate::dto::one_line(s, 40)
        ))
    })?;
    u64::try_from(t.as_second()).map_err(|_| CliError::Usage(format!("--{flag} is before 1970")))
}

/// A `--since`/`--until` day (YYYY-MM-DD, UTC) as Unix seconds at its start.
/// `--until` names the last day included, so it reads as the next day's start.
pub fn day_start(flag: &str, s: &str, inclusive_end: bool) -> Result<u64, CliError> {
    let (y, m, d) = pk_cli_core::dates::parse_iso(s).map_err(|_| {
        CliError::Usage(format!(
            "--{flag} `{}` is not a date (YYYY-MM-DD)",
            crate::dto::one_line(s, 20)
        ))
    })?;
    let date = jiff::civil::Date::new(y as i16, m as i8, d as i8)
        .map_err(|_| CliError::Usage(format!("--{flag} `{s}` is not a date (YYYY-MM-DD)")))?;
    let date = if inclusive_end {
        date.tomorrow()
            .map_err(|_| CliError::Usage(format!("--{flag} is out of range")))?
    } else {
        date
    };
    let t = date
        .to_zoned(jiff::tz::TimeZone::UTC)
        .map_err(|_| CliError::Usage(format!("--{flag} is out of range")))?
        .timestamp()
        .as_second();
    u64::try_from(t).map_err(|_| CliError::Usage(format!("--{flag} is before 1970")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_times_read_as_utc() {
        assert_eq!(
            rfc3339("2027-01-05T18:00:00+0000").as_deref(),
            Some("2027-01-05T18:00:00Z")
        );
        assert_eq!(
            rfc3339("2027-01-05T13:00:00-0500").as_deref(),
            Some("2027-01-05T18:00:00Z")
        );
        assert_eq!(rfc3339("2027-01-05T18:00:00Z").as_deref(), Some("2027-01-05T18:00:00Z"));
        assert_eq!(rfc3339("yesterday"), None);
        assert_eq!(from_unix(1_800_000_000), "2027-01-15T08:00:00Z");
    }

    #[test]
    fn a_scheduled_time_reads_as_a_number_or_as_text() {
        let at = |v: serde_json::Value| either(&v).map(|t| t.to_string());
        let want = Some("2027-01-15T08:00:00Z".to_string());
        assert_eq!(at(1_800_000_000.into()), want);
        assert_eq!(at("2027-01-15T08:00:00+0000".into()), want);
        assert_eq!(at("soon".into()), None);
        assert_eq!(at(serde_json::Value::Null), None);
    }

    #[test]
    fn days_are_utc_and_until_includes_its_day() {
        assert_eq!(
            day_start("since", "2027-01-15", false).unwrap(),
            1_800_000_000 - 8 * 3600
        );
        assert_eq!(
            day_start("until", "2027-01-15", true).unwrap(),
            1_800_000_000 + 16 * 3600
        );
        assert_eq!(day_start("since", "15/01/2027", false).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn publish_at_needs_an_offset() {
        assert_eq!(
            parse_publish_at("at", "2027-01-15T03:00:00-05:00").unwrap(),
            1_800_000_000
        );
        assert_eq!(
            parse_publish_at("at", "2027-01-15T03:00:00").unwrap_err().exit_code(),
            2
        );
    }
}
