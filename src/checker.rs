//! Background checker.
//!
//! Every few seconds the checker looks for monitors that are due, then checks
//! them all in parallel (limited by `MAX_CONCURRENT`). Results are stored in
//! the `checks` table, the monitor's status is updated, and up ⇄ down changes
//! are recorded as incidents. Each incident change also queues an email
//! notification in the same transaction (see `crate::notify`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::SqlitePool;
use tokio::sync::{Mutex, Semaphore};

use crate::time;

/// How often the checker looks for monitors that are due.
const TICK: Duration = Duration::from_secs(5);
/// Maximum number of checks running at the same time.
const MAX_CONCURRENT: usize = 50;
/// Delay before retrying a failed check (avoids false alarms).
const RETRY_DELAY: Duration = Duration::from_secs(3);
/// How long a connectivity result is reused before probing again.
const CONNECTIVITY_CACHE: Duration = Duration::from_secs(30);

#[derive(sqlx::FromRow)]
struct DueMonitor {
    id: i64,
    user_id: i64,
    name: String,
    url: String,
    timeout_secs: i64,
    status: String,
}

/// The result of a single check.
struct CheckResult {
    is_up: bool,
    status_code: Option<i64>,
    response_ms: Option<i64>,
    error: Option<String>,
    /// Short root-cause code when the check failed (see `crate::cause`).
    cause: Option<String>,
}

pub async fn run(db: SqlitePool, connectivity_urls: Vec<String>) {
    let client = reqwest::Client::builder()
        .user_agent(concat!("HypeUp-Monitor/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("failed to build HTTP client");

    let net = Arc::new(Connectivity {
        client: client.clone(),
        urls: connectivity_urls,
        last: Mutex::new(None),
    });
    let limiter = Arc::new(Semaphore::new(MAX_CONCURRENT));
    let mut ticker = tokio::time::interval(TICK);

    tracing::info!("checker started");
    loop {
        ticker.tick().await;
        if let Err(e) = tick(&db, &client, &net, &limiter).await {
            tracing::error!("checker failed: {e:#}");
        }
    }
}

async fn tick(
    db: &SqlitePool,
    client: &reqwest::Client,
    net: &Arc<Connectivity>,
    limiter: &Arc<Semaphore>,
) -> anyhow::Result<()> {
    let now = time::now();

    let due = sqlx::query_as::<_, DueMonitor>(
        "SELECT id, user_id, name, url, timeout_secs, status FROM monitors
         WHERE enabled = 1
           AND (last_checked_at IS NULL OR last_checked_at + interval_secs <= ?)",
    )
    .bind(now)
    .fetch_all(db)
    .await?;

    for monitor in due {
        // "Claim" this monitor by setting last_checked_at to now, so the next
        // tick doesn't pick it up again while it is still being checked.
        sqlx::query("UPDATE monitors SET last_checked_at = ? WHERE id = ?")
            .bind(now)
            .bind(monitor.id)
            .execute(db)
            .await?;

        let permit = limiter.clone().acquire_owned().await?;
        let db = db.clone();
        let client = client.clone();
        let net = net.clone();
        tokio::spawn(async move {
            if let Err(e) = check_and_record(&db, &client, &net, &monitor).await {
                tracing::error!("failed to check monitor #{}: {e:#}", monitor.id);
            }
            drop(permit);
        });
    }
    Ok(())
}

async fn check_and_record(
    db: &SqlitePool,
    client: &reqwest::Client,
    net: &Connectivity,
    monitor: &DueMonitor,
) -> anyhow::Result<()> {
    let timeout = Duration::from_secs(monitor.timeout_secs.clamp(1, 60) as u64);

    let mut result = check_url(client, &monitor.url, timeout).await;
    if !result.is_up {
        // Retry once before declaring the website down.
        tokio::time::sleep(RETRY_DELAY).await;
        result = check_url(client, &monitor.url, timeout).await;
    }
    if !result.is_up && !net.is_online().await {
        // The failure is on our side (this server has no internet), not the
        // website's. Record nothing: no false incident, no false email. The
        // monitor is checked again at its next interval.
        tracing::warn!(
            "skipped result for {}: this server seems to be offline",
            monitor.url
        );
        return Ok(());
    }

    let checked_at = time::now();
    let new_status = if result.is_up { "up" } else { "down" };

    let mut tx = db.begin().await?;

    sqlx::query(
        "INSERT INTO checks (monitor_id, checked_at, is_up, status_code, response_ms, error)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(monitor.id)
    .bind(checked_at)
    .bind(result.is_up)
    .bind(result.status_code)
    .bind(result.response_ms)
    .bind(&result.error)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE monitors
         SET status_changed_at = CASE WHEN status = ? THEN status_changed_at ELSE ? END,
             status = ?, last_checked_at = ?, last_status_code = ?,
             last_response_ms = ?, last_error = ?
         WHERE id = ?",
    )
    .bind(new_status)
    .bind(checked_at)
    .bind(new_status)
    .bind(checked_at)
    .bind(result.status_code)
    .bind(result.response_ms)
    .bind(&result.error)
    .bind(monitor.id)
    .execute(&mut *tx)
    .await?;

    // Record an incident when the status changes.
    // (The previous status can be 'pending', e.g. after a monitor was paused
    // and resumed, so we also check whether an incident is still open.)
    if new_status != monitor.status {
        let (open_incidents,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM incidents WHERE monitor_id = ? AND resolved_at IS NULL",
        )
        .bind(monitor.id)
        .fetch_one(&mut *tx)
        .await?;

        if new_status == "down" && open_incidents == 0 {
            let reason = result.error.clone().unwrap_or_else(|| "unknown".into());
            let (incident_id,): (i64,) = sqlx::query_as(
                "INSERT INTO incidents (monitor_id, started_at, reason, cause)
                 VALUES (?, ?, ?, ?) RETURNING id",
            )
            .bind(monitor.id)
            .bind(checked_at)
            .bind(&reason)
            .bind(&result.cause)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO notifications
                     (user_id, monitor_id, incident_id, kind, next_attempt_at, created_at)
                 VALUES (?, ?, ?, 'down', ?, ?)",
            )
            .bind(monitor.user_id)
            .bind(monitor.id)
            .bind(incident_id)
            .bind(checked_at)
            .bind(checked_at)
            .execute(&mut *tx)
            .await?;
            tracing::warn!("DOWN: {} ({}) — {reason}", monitor.name, monitor.url);
        } else if new_status == "up" && open_incidents > 0 {
            sqlx::query(
                "INSERT OR IGNORE INTO notifications
                     (user_id, monitor_id, incident_id, kind, next_attempt_at, created_at)
                 SELECT ?, monitor_id, id, 'up', ?, ?
                 FROM incidents WHERE monitor_id = ? AND resolved_at IS NULL",
            )
            .bind(monitor.user_id)
            .bind(checked_at)
            .bind(checked_at)
            .bind(monitor.id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE incidents SET resolved_at = ?
                 WHERE monitor_id = ? AND resolved_at IS NULL",
            )
            .bind(checked_at)
            .bind(monitor.id)
            .execute(&mut *tx)
            .await?;
            tracing::info!("BACK UP: {} ({})", monitor.name, monitor.url);
        }
    }

    tx.commit().await?;
    Ok(())
}

/// Send a GET request to the URL. Counts as "up" when the HTTP status is below 400.
async fn check_url(client: &reqwest::Client, url: &str, timeout: Duration) -> CheckResult {
    let start = Instant::now();
    let response = client.get(url).timeout(timeout).send().await;
    let elapsed = start.elapsed().as_millis() as i64;

    match response {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let is_up = code < 400;
            CheckResult {
                is_up,
                status_code: Some(code as i64),
                response_ms: Some(elapsed),
                error: (!is_up).then(|| {
                    format!(
                        "HTTP {code} {}",
                        resp.status().canonical_reason().unwrap_or("")
                    )
                    .trim()
                    .to_string()
                }),
                cause: (!is_up).then(|| code.to_string()),
            }
        }
        Err(e) => {
            let (message, cause) = describe_error(&e, timeout);
            CheckResult {
                is_up: false,
                status_code: None,
                response_ms: None,
                error: Some(message),
                cause: Some(cause.into()),
            }
        }
    }
}

/// Turn a reqwest error into a human-friendly message and a root-cause code.
fn describe_error(e: &reqwest::Error, timeout: Duration) -> (String, &'static str) {
    if e.is_timeout() {
        return (
            format!("Timeout: no response within {} seconds", timeout.as_secs()),
            "T/O",
        );
    }
    if e.is_redirect() {
        return ("Too many redirects".into(), "RDR");
    }

    // Walk the error chain: the deepest error says what really went wrong,
    // and the full chain text lets us classify it.
    let mut chain = e.to_string();
    let mut source: &dyn std::error::Error = e;
    while let Some(next) = source.source() {
        chain.push_str(" | ");
        chain.push_str(&next.to_string());
        source = next;
    }
    let root = source.to_string();
    let lower = chain.to_lowercase();

    let cause = if lower.contains("dns")
        || lower.contains("lookup")
        || lower.contains("no such host")
        || lower.contains("name or service not known")
    {
        "DNS"
    } else if lower.contains("refused") {
        "REF"
    } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("ssl") {
        "SSL"
    } else {
        "CON"
    };

    if e.is_connect() {
        (format!("Connection failed: {root}"), cause)
    } else {
        (format!("Error: {root}"), cause)
    }
}

/// Every hour, delete check history older than `retention_days`.
pub async fn cleanup_loop(db: SqlitePool, retention_days: i64) {
    let mut ticker = tokio::time::interval(Duration::from_secs(3600));
    loop {
        ticker.tick().await;
        let cutoff = time::now() - retention_days * 86400;
        match sqlx::query("DELETE FROM checks WHERE checked_at < ?")
            .bind(cutoff)
            .execute(&db)
            .await
        {
            Ok(r) if r.rows_affected() > 0 => {
                tracing::info!("cleaned up {} old checks", r.rows_affected())
            }
            Ok(_) => {}
            Err(e) => tracing::error!("failed to clean up old checks: {e}"),
        }
    }
}

/// Answers "does this server have internet right now?", so that our own
/// outage is never reported as the website's outage. Results are cached for
/// `CONNECTIVITY_CACHE` so many failing monitors cause only one probe.
struct Connectivity {
    client: reqwest::Client,
    urls: Vec<String>,
    last: Mutex<Option<(Instant, bool)>>,
}

impl Connectivity {
    async fn is_online(&self) -> bool {
        if self.urls.is_empty() {
            return true; // check disabled
        }
        // Holding the lock while probing makes concurrent callers wait for
        // one shared probe instead of each starting their own.
        let mut last = self.last.lock().await;
        if let Some((at, online)) = *last
            && at.elapsed() < CONNECTIVITY_CACHE
        {
            return online;
        }
        let mut online = false;
        for url in &self.urls {
            // Any HTTP response at all proves the connection works.
            if self.client.get(url).timeout(Duration::from_secs(5)).send().await.is_ok() {
                online = true;
                break;
            }
        }
        if !online {
            tracing::warn!("connectivity check failed: none of {:?} answered", self.urls);
        }
        *last = Some((Instant::now(), online));
        online
    }
}