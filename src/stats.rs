//! Uptime statistics.
//!
//! Uptime percentages are *time based*: they come from incident durations,
//! not from counting checks. Incidents are kept forever (only raw checks are
//! cleaned up), so 7 / 30 / 365-day uptime stays accurate.

use std::collections::HashMap;

use sqlx::SqlitePool;

use crate::time;

pub const DAY: i64 = 86400;

/// Downtime overlapping a time window.
#[derive(Default, Clone, Copy)]
pub struct Downtime {
    pub secs: i64,
    pub incidents: i64,
}

/// Downtime per monitor for all monitors of a user, within [start, end).
pub async fn downtime_by_monitor(
    db: &SqlitePool,
    user_id: i64,
    start: i64,
    end: i64,
) -> sqlx::Result<HashMap<i64, Downtime>> {
    let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT i.monitor_id,
                COALESCE(SUM(MIN(COALESCE(i.resolved_at, ?1), ?1) - MAX(i.started_at, ?2)), 0),
                COUNT(*)
         FROM incidents i JOIN monitors m ON m.id = i.monitor_id
         WHERE m.user_id = ?3 AND i.started_at < ?1 AND COALESCE(i.resolved_at, ?1) > ?2
         GROUP BY i.monitor_id",
    )
    .bind(end)
    .bind(start)
    .bind(user_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(id, secs, incidents)| (id, Downtime { secs, incidents }))
        .collect())
}

/// Downtime of a single monitor within [start, end).
pub async fn downtime(
    db: &SqlitePool,
    monitor_id: i64,
    start: i64,
    end: i64,
) -> sqlx::Result<Downtime> {
    let (secs, incidents): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(MIN(COALESCE(resolved_at, ?1), ?1) - MAX(started_at, ?2)), 0),
                COUNT(*)
         FROM incidents
         WHERE monitor_id = ?3 AND started_at < ?1 AND COALESCE(resolved_at, ?1) > ?2",
    )
    .bind(end)
    .bind(start)
    .bind(monitor_id)
    .fetch_one(db)
    .await?;
    Ok(Downtime { secs, incidents })
}

/// Length of the window [start, end) that the monitor actually existed for.
pub fn monitored_secs(start: i64, end: i64, created_at: i64) -> i64 {
    (end - start.max(created_at)).max(0)
}

/// Uptime percentage, or `None` when there is nothing to measure yet.
pub fn uptime_percent(down: Downtime, monitored: i64) -> Option<f64> {
    (monitored > 0).then(|| (100.0 * (1.0 - down.secs as f64 / monitored as f64)).clamp(0.0, 100.0))
}

/// "99.95%" or "—".
pub fn format_percent(value: Option<f64>) -> String {
    match value {
        Some(v) if v >= 100.0 => "100%".into(),
        Some(v) => format!("{:.3}%", (v * 1000.0).floor() / 1000.0),
        None => "—".into(),
    }
}

/// Mean time between failures, e.g. "55.29h", or "—" without failures.
pub fn format_mtbf(monitored: i64, down: Downtime) -> String {
    if down.incidents == 0 {
        "—".into()
    } else {
        let up_secs = (monitored - down.secs).max(0) as f64;
        format!("{:.2}h", up_secs / down.incidents as f64 / 3600.0)
    }
}

/// One bar in an uptime bar strip (one hour).
pub struct Bar {
    /// CSS class: "up", "down" or "empty".
    pub class: &'static str,
    pub title: String,
}

/// Hourly bars for the last 24 hours, per monitor. Oldest bar first.
/// With `monitor_id`, only that monitor is loaded.
pub async fn hourly_bars(
    db: &SqlitePool,
    user_id: i64,
    monitor_id: Option<i64>,
    now: i64,
) -> sqlx::Result<HashMap<i64, Vec<Bar>>> {
    let start = now - DAY;
    let rows: Vec<(i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT c.monitor_id, (c.checked_at - ?1) / 3600 AS bucket, COUNT(*), SUM(c.is_up)
         FROM checks c JOIN monitors m ON m.id = c.monitor_id
         WHERE m.user_id = ?2 AND c.checked_at >= ?1 AND (?3 IS NULL OR c.monitor_id = ?3)
         GROUP BY c.monitor_id, bucket",
    )
    .bind(start)
    .bind(user_id)
    .bind(monitor_id)
    .fetch_all(db)
    .await?;

    let mut counts: HashMap<i64, [(i64, i64); 24]> = HashMap::new();
    for (id, bucket, total, up) in rows {
        let slot = bucket.clamp(0, 23) as usize;
        let entry = counts.entry(id).or_insert([(0, 0); 24]);
        entry[slot].0 += total;
        entry[slot].1 += up;
    }

    Ok(counts
        .into_iter()
        .map(|(id, slots)| {
            let bars = slots
                .iter()
                .enumerate()
                .map(|(i, &(total, up))| {
                    let from = time::format_short(start + i as i64 * 3600);
                    let (class, detail) = match (total, up) {
                        (0, _) => ("empty", "no data".to_string()),
                        (t, u) if u == t => ("up", format!("{t} checks, all up")),
                        (t, u) => ("down", format!("{t} checks, {} down", t - u)),
                    };
                    Bar {
                        class,
                        title: format!("{from} — {detail}"),
                    }
                })
                .collect();
            (id, bars)
        })
        .collect())
}

/// 24 empty bars, for monitors without any checks yet.
pub fn empty_bars() -> Vec<Bar> {
    (0..24)
        .map(|_| Bar {
            class: "empty",
            title: "no data".into(),
        })
        .collect()
}
