//! Scheduling primitives for "send later" and automations: pending-send
//! persistence, due-time partitioning, cancellation, and a small strict UTC
//! datetime parser/formatter. egui-free so it is unit-testable without a UI.

use {
    serde::{Deserialize, Serialize},
    std::path::Path,
};

/// File name of the pending-send store inside the session directory.
pub const PENDING_FILE: &str = "pending.json";

/// A message scheduled to be sent at a future moment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingSend {
    pub id:          String,
    /// Due time as Unix epoch seconds.
    pub due_at_secs: u64,
    pub message:     String,
    /// Target session id; `None` = the session active at fire time.
    #[serde(default)]
    pub session_id:  Option<String>,
}

/// Full path of the pending-send file inside `session_dir`.
pub fn pending_path(session_dir: &Path) -> std::path::PathBuf { session_dir.join(PENDING_FILE) }

/// Load pending sends, tolerating a missing or corrupt file.
pub fn load_pending(path: &Path) -> Vec<PendingSend> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Persist `pending` to `path`.
pub fn save_pending(path: &Path, pending: &[PendingSend]) -> std::io::Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(pending)?)
}

/// Current time as Unix epoch seconds.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Split `pending` into sends due at/before `now_secs` and those still in the
/// future. Order is preserved within each half.
pub fn partition_due(
    pending: &[PendingSend],
    now_secs: u64,
) -> (Vec<PendingSend>, Vec<PendingSend>) {
    let mut due = Vec::new();
    let mut rest = Vec::new();
    for p in pending {
        if p.due_at_secs <= now_secs {
            due.push(p.clone());
        } else {
            rest.push(p.clone());
        }
    }
    (due, rest)
}

/// Remove a pending send by id. Returns `true` if one was removed.
pub fn cancel_pending(pending: &mut Vec<PendingSend>, id: &str) -> bool {
    let before = pending.len();
    pending.retain(|p| p.id != id);
    pending.len() != before
}

/// Due time for a send scheduled `delay_secs` from now (saturating).
pub fn due_in_secs(delay_secs: u64) -> u64 { now_secs().saturating_add(delay_secs) }

/// Parse a strict UTC datetime `YYYY-MM-DDTHH:MM[:SS]Z` into epoch seconds.
/// Seconds are optional and default to 0. Any deviation (missing `Z`, out of
/// range numbers, wrong shape) returns `None`.
pub fn parse_utc_datetime(input: &str) -> Option<u64> {
    let input = input.trim();
    let rest = input.strip_suffix('Z')?;
    let (date, time) = rest.split_once('T')?;

    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: u32 = date_parts.next()?.parse().ok()?;
    let day: u32 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut time_parts = time.split(':');
    let hour: u32 = time_parts.next()?.parse().ok()?;
    let minute: u32 = time_parts.next()?.parse().ok()?;
    let second: u32 = time_parts
        .next()
        .map(|s| s.parse().ok())
        .unwrap_or(Some(0))?;
    if time_parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(
        (days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
            as u64,
    )
}

/// Format epoch seconds as a UTC datetime `YYYY-MM-DD HH:MM:SS`.
pub fn format_utc(secs: u64) -> String {
    let secs = i64::try_from(secs).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Current UTC time as a `DATETIME_FORMAT_HINT` string
/// (`YYYY-MM-DDTHH:MM:SSZ`), for prefilling datetime inputs.
pub fn utc_now_datetime_string() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}Z", format_utc(secs).replace(' ', "T"))
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Hinnant algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: calendar date for days since epoch.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::{
        PendingSend,
        cancel_pending,
        format_utc,
        load_pending,
        parse_utc_datetime,
        partition_due,
        pending_path,
        save_pending,
        utc_now_datetime_string,
    };

    fn send(id: &str, due: u64) -> PendingSend {
        PendingSend {
            id:          id.to_string(),
            due_at_secs: due,
            message:     "hello".to_string(),
            session_id:  None,
        }
    }

    #[test]
    fn save_load_round_trip() {
        let dir = std::env::temp_dir().join("lithe-sched-1");
        std::fs::create_dir_all(&dir).unwrap();
        let path = pending_path(&dir);
        let pending = vec![send("a", 100), send("b", 200)];
        save_pending(&path, &pending).unwrap();
        assert_eq!(load_pending(&path), pending);
    }

    #[test]
    fn missing_pending_file_loads_empty() {
        let dir = std::env::temp_dir().join("lithe-sched-2");
        let path = pending_path(&dir);
        assert!(load_pending(&path).is_empty());
    }

    #[test]
    fn partition_due_splits_by_now() {
        let pending = vec![send("past", 100), send("exact", 150), send("future", 200)];
        let (due, rest) = partition_due(&pending, 150);
        assert_eq!(due.len(), 2);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "future");
    }

    #[test]
    fn cancel_removes_only_the_named_send() {
        let mut pending = vec![send("a", 1), send("b", 2)];
        assert!(cancel_pending(&mut pending, "a"));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "b");
        assert!(!cancel_pending(&mut pending, "missing"));
    }

    #[test]
    fn known_epoch_dates_parse() {
        assert_eq!(parse_utc_datetime("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc_datetime("1970-01-01T00:00:01Z"), Some(1));
        assert_eq!(parse_utc_datetime("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(
            parse_utc_datetime("2000-01-01T00:00:00Z"),
            Some(946_684_800)
        );
        assert_eq!(
            parse_utc_datetime("2026-01-01T00:00:00Z"),
            Some(1_767_225_600)
        );
    }

    #[test]
    fn seconds_field_is_optional() {
        assert_eq!(parse_utc_datetime("2000-01-01T00:00Z"), Some(946_684_800));
    }

    #[test]
    fn invalid_datetimes_return_none() {
        for bad in [
            "",
            "2000-01-01 00:00Z",
            "2000-01-01T00:00",
            "2000-13-01T00:00Z",
            "2000-01-32T00:00Z",
            "2000-01-01T24:00Z",
            "2000-01-01T00:60Z",
            "2000-01-01T00:00:60Z",
            "2000-01-01",
            "not a date",
        ] {
            assert_eq!(parse_utc_datetime(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn format_utc_round_trips_epoch() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00");
        assert_eq!(format_utc(946_684_800), "2000-01-01 00:00:00");
        assert_eq!(format_utc(1_767_225_600), "2026-01-01 00:00:00");
    }

    #[test]
    fn utc_now_datetime_string_round_trips_through_parser() {
        // The prefill must be parseable by the same parser that validates the
        // field, or the prefill would immediately show as invalid.
        let now = utc_now_datetime_string();
        assert!(now.ends_with('Z'), "expected trailing Z, got {now:?}");
        assert!(
            parse_utc_datetime(&now).is_some(),
            "prefill should parse, got {now:?}"
        );
    }
}
