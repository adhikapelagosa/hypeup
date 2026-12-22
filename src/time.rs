//! Time helpers. The database stores UNIX timestamps (UTC); times are
//! displayed in the offset configured by `DISPLAY_UTC_OFFSET`.

use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset, Utc};

static DISPLAY_OFFSET: OnceLock<FixedOffset> = OnceLock::new();

/// Set the display timezone once at startup.
pub fn set_display_offset(hours: i32) {
    let offset = FixedOffset::east_opt(hours * 3600).unwrap_or(FixedOffset::east_opt(0).unwrap());
    let _ = DISPLAY_OFFSET.set(offset);
}

fn display_offset() -> FixedOffset {
    *DISPLAY_OFFSET.get_or_init(|| FixedOffset::east_opt(0).unwrap())
}

pub fn now() -> i64 {
    Utc::now().timestamp()
}

/// Example: "22 Dec 2026 14:05:09"
pub fn format_ts(ts: i64) -> String {
    match DateTime::from_timestamp(ts, 0) {
        Some(dt) => dt
            .with_timezone(&display_offset())
            .format("%d %b %Y %H:%M:%S")
            .to_string(),
        None => "-".into(),
    }
}

/// Example: "just now", "5 minutes ago", "2 hours ago"
pub fn ago(ts: i64) -> String {
    let diff = (now() - ts).max(0);
    match diff {
        0..=9 => "just now".into(),
        10..=59 => format!("{diff} seconds ago"),
        60..=3599 => plural(diff / 60, "minute") + " ago",
        3600..=86399 => plural(diff / 3600, "hour") + " ago",
        _ => plural(diff / 86400, "day") + " ago",
    }
}

/// Example: "Dec 22, 14:45" — used for chart axes and compact tables.
pub fn format_short(ts: i64) -> String {
    match DateTime::from_timestamp(ts, 0) {
        Some(dt) => dt
            .with_timezone(&display_offset())
            .format("%b %d, %H:%M")
            .to_string(),
        None => "-".into(),
    }
}

/// Compact duration using the two largest units.
/// Examples: "2mo 29d", "1d 11h", "5m 7s", "48s".
pub fn compact(secs: i64) -> String {
    const UNITS: [(i64, &str); 5] = [
        (30 * 86400, "mo"),
        (86400, "d"),
        (3600, "h"),
        (60, "m"),
        (1, "s"),
    ];
    let mut rest = secs.max(0);
    let mut parts = Vec::new();
    for (size, label) in UNITS {
        if rest >= size {
            parts.push(format!("{}{label}", rest / size));
            rest %= size;
        }
        if parts.len() == 2 {
            break;
        }
    }
    if parts.is_empty() {
        "0s".into()
    } else {
        parts.join(" ")
    }
}

/// Label for a check interval, e.g. 60 -> "1 minute".
pub fn interval_label(secs: i64) -> String {
    if secs % 3600 == 0 {
        plural(secs / 3600, "hour")
    } else if secs % 60 == 0 {
        plural(secs / 60, "minute")
    } else {
        plural(secs, "second")
    }
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// The display timezone as text, e.g. "UTC+7" or "UTC-3:30".
pub fn zone_label() -> String {
    let secs = display_offset().local_minus_utc();
    let sign = if secs < 0 { '-' } else { '+' };
    let (h, m) = (secs.abs() / 3600, secs.abs() % 3600 / 60);
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}
