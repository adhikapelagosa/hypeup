//! Monitoring: monitor list, monitor detail, and create/edit/delete actions.

use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use super::{Shell, not_found, render, safe_next};
use crate::{
    AppState,
    auth::CurrentUser,
    cause,
    chart::{self, ResponseChart},
    error::AppResult,
    stats::{self, Bar, DAY, Downtime},
    time,
};

/// Check interval choices offered in the form (seconds).
const INTERVAL_OPTIONS: [i64; 7] = [30, 60, 120, 300, 600, 1800, 3600];

/// A monitor row as read from the database.
#[derive(sqlx::FromRow)]
struct MonitorRow {
    id: i64,
    name: String,
    url: String,
    interval_secs: i64,
    timeout_secs: i64,
    enabled: bool,
    status: String,
    status_changed_at: Option<i64>,
    last_checked_at: Option<i64>,
    last_status_code: Option<i64>,
    last_response_ms: Option<i64>,
    last_error: Option<String>,
    created_at: i64,
}

const MONITOR_COLUMNS: &str = "id, name, url, interval_secs, timeout_secs, enabled, status,
    status_changed_at, last_checked_at, last_status_code, last_response_ms, last_error, created_at";

impl MonitorRow {
    /// CSS class and label: up / down / pending / paused.
    fn state(&self) -> (&'static str, &'static str) {
        if !self.enabled {
            return ("paused", "Paused");
        }
        match self.status.as_str() {
            "up" => ("up", "Up"),
            "down" => ("down", "Down"),
            _ => ("pending", "Pending"),
        }
    }

    /// Seconds the monitor has been in its current state.
    fn state_age(&self, now: i64) -> i64 {
        now - self.status_changed_at.unwrap_or(self.created_at)
    }

    /// "Up 2d 4h", "Down 5m 7s", "Paused 1h 2m", "Waiting for first check".
    fn since_label(&self, now: i64) -> String {
        let (state, label) = self.state();
        if state == "pending" {
            "Waiting for first check".into()
        } else {
            format!("{label} {}", time::compact(self.state_age(now)))
        }
    }
}

/// Short interval label for lists, e.g. "30 sec", "5 min", "1 hr".
fn short_interval(secs: i64) -> String {
    if secs % 3600 == 0 {
        format!("{} hr", secs / 3600)
    } else if secs % 60 == 0 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} sec")
    }
}

/// "example.com/path" — the URL without its scheme, for compact display.
fn display_url(url: &str) -> String {
    url.split_once("://").map(|(_, rest)| rest).unwrap_or(url).to_string()
}

async fn find_monitor(state: &AppState, user_id: i64, id: i64) -> AppResult<Option<MonitorRow>> {
    Ok(sqlx::query_as::<_, MonitorRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {MONITOR_COLUMNS} FROM monitors WHERE id = ? AND user_id = ?"
    )))
    .bind(id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?)
}

// ─────────────────────────────── Monitor list ───────────────────────────────

struct MonitorItem {
    id: i64,
    name: String,
    url: String,
    state: &'static str,
    since: String,
    interval: String,
    uptime_24h: String,
    bars: Vec<Bar>,
    enabled: bool,
}

struct FilterOption {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

#[derive(Template)]
#[template(path = "monitors.html")]
struct MonitorsPage {
    shell: Shell,
    monitors: Vec<MonitorItem>,
    total: usize,
    q: String,
    status_options: Vec<FilterOption>,
    sort_options: Vec<FilterOption>,
    filtered: bool,
    count_up: usize,
    count_down: usize,
    count_paused: usize,
    count_pending: usize,
    uptime_24h: String,
    mtbf_24h: String,
    incidents_24h: i64,
    since_incident: String,
    /// False when SMTP is not configured: the page shows a warning.
    mail_enabled: bool,
}

#[derive(Deserialize)]
pub struct ListQuery {
    q: Option<String>,
    status: Option<String>,
    sort: Option<String>,
}

fn options(
    all: &[(&'static str, &'static str)],
    selected: &str,
) -> Vec<FilterOption> {
    all.iter()
        .map(|&(value, label)| FilterOption {
            value,
            label,
            selected: value == selected,
        })
        .collect()
}

pub async fn monitor_list(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<ListQuery>,
) -> AppResult<Response> {
    let now = time::now();
    let rows = sqlx::query_as::<_, MonitorRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {MONITOR_COLUMNS} FROM monitors WHERE user_id = ?"
    )))
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let downtime = stats::downtime_by_monitor(&state.db, user.id, now - DAY, now).await?;
    let mut bars = stats::hourly_bars(&state.db, user.id, None, now).await?;

    // Account-wide numbers for the side panel (always over all monitors).
    let mut count_up = 0;
    let mut count_down = 0;
    let mut count_paused = 0;
    let mut count_pending = 0;
    let mut total_monitored = 0;
    let mut total_down = Downtime::default();
    for m in &rows {
        match m.state().0 {
            "up" => count_up += 1,
            "down" => count_down += 1,
            "paused" => count_paused += 1,
            _ => count_pending += 1,
        }
        if m.last_checked_at.is_some() {
            total_monitored += stats::monitored_secs(now - DAY, now, m.created_at);
            let d = downtime.get(&m.id).copied().unwrap_or_default();
            total_down.secs += d.secs;
            total_down.incidents += d.incidents;
        }
    }

    let (open, last_resolved): (i64, Option<i64>) = sqlx::query_as(
        "SELECT COALESCE(SUM(i.resolved_at IS NULL), 0), MAX(i.resolved_at)
         FROM incidents i JOIN monitors m ON m.id = i.monitor_id WHERE m.user_id = ?",
    )
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;
    let since_incident = if open > 0 {
        "Ongoing".to_string()
    } else {
        match last_resolved {
            Some(ts) => time::compact(now - ts),
            None => "No incidents yet".to_string(),
        }
    };

    // Filter, then sort.
    let q = query.q.unwrap_or_default().trim().to_string();
    let q_lower = q.to_lowercase();
    let status = query.status.unwrap_or_else(|| "all".into());
    let sort = query.sort.unwrap_or_else(|| "down".into());

    let mut items: Vec<(MonitorRow, Option<f64>)> = rows
        .into_iter()
        .filter(|m| {
            q_lower.is_empty()
                || m.name.to_lowercase().contains(&q_lower)
                || m.url.to_lowercase().contains(&q_lower)
        })
        .filter(|m| status == "all" || m.state().0 == status)
        .map(|m| {
            let uptime = if m.last_checked_at.is_some() {
                let d = downtime.get(&m.id).copied().unwrap_or_default();
                stats::uptime_percent(d, stats::monitored_secs(now - DAY, now, m.created_at))
            } else {
                None
            };
            (m, uptime)
        })
        .collect();

    let state_rank = |s: &str| match s {
        "down" => 0,
        "pending" => 1,
        "up" => 2,
        _ => 3,
    };
    match sort.as_str() {
        "name" => items.sort_by_key(|(m, _)| m.name.to_lowercase()),
        "uptime" => items.sort_by(|(a, ua), (b, ub)| {
            ua.unwrap_or(101.0)
                .total_cmp(&ub.unwrap_or(101.0))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        "newest" => items.sort_by_key(|(m, _)| std::cmp::Reverse(m.created_at)),
        _ => items.sort_by_key(|(m, _)| (state_rank(m.state().0), m.name.to_lowercase())),
    }

    let total = count_up + count_down + count_paused + count_pending;
    let monitors = items
        .into_iter()
        .map(|(m, uptime)| MonitorItem {
            id: m.id,
            state: m.state().0,
            since: m.since_label(now),
            interval: short_interval(m.interval_secs),
            uptime_24h: stats::format_percent(uptime),
            bars: bars.remove(&m.id).unwrap_or_else(stats::empty_bars),
            url: display_url(&m.url),
            enabled: m.enabled,
            name: m.name,
        })
        .collect();

    render(MonitorsPage {
        shell: Shell::new(&user, "monitoring"),
        monitors,
        total,
        filtered: !q.is_empty() || status != "all",
        q,
        status_options: options(
            &[
                ("all", "All statuses"),
                ("up", "Up"),
                ("down", "Down"),
                ("paused", "Paused"),
                ("pending", "Pending"),
            ],
            &status,
        ),
        sort_options: options(
            &[
                ("down", "Down first"),
                ("name", "Name"),
                ("uptime", "Lowest uptime"),
                ("newest", "Newest"),
            ],
            &sort,
        ),
        count_up,
        count_down,
        count_paused,
        count_pending,
        uptime_24h: stats::format_percent(stats::uptime_percent(total_down, total_monitored)),
        mtbf_24h: stats::format_mtbf(total_monitored, total_down),
        incidents_24h: total_down.incidents,
        since_incident,
        mail_enabled: state.config.smtp.is_some(),
    })
}

// ────────────────────────────── Monitor detail ──────────────────────────────

struct PeriodStat {
    label: &'static str,
    uptime: String,
    /// "1 incident, 5m 7s down"
    detail: String,
    /// CSS class for the uptime number: "good", "warn" or "bad".
    tone: &'static str,
}

struct NotificationView {
    /// "Down alert" or "Recovery alert"
    label: &'static str,
    /// CSS class and text: sent / pending / failed / skipped
    status: String,
    when: String,
    /// Error or reason, shown as a tooltip.
    note: String,
}

struct IncidentRowView {
    ongoing: bool,
    tag: String,
    label: String,
    reason: String,
    started: String,
    duration: String,
}

#[derive(Template)]
#[template(path = "monitor_detail.html")]
struct DetailPage {
    shell: Shell,
    id: i64,
    name: String,
    url: String,
    state: &'static str,
    state_label: &'static str,
    state_detail: String,
    enabled: bool,
    last_error: String,
    last_check: String,
    last_check_detail: String,
    uptime_24h: String,
    detail_24h: String,
    bars: Vec<Bar>,
    periods: Vec<PeriodStat>,
    mtbf: String,
    chart: ResponseChart,
    incidents: Vec<IncidentRowView>,
    notify_email: String,
    mail_enabled: bool,
    notifications: Vec<NotificationView>,
    interval: String,
    timeout: String,
    created: String,
    self_path: String,
}

fn tone(uptime: Option<f64>) -> &'static str {
    match uptime {
        Some(v) if v >= 99.0 => "good",
        Some(v) if v >= 95.0 => "warn",
        Some(_) => "bad",
        None => "",
    }
}

fn downtime_detail(d: Downtime) -> String {
    let incidents = if d.incidents == 1 {
        "1 incident".to_string()
    } else {
        format!("{} incidents", d.incidents)
    };
    let down = if d.secs == 0 { "0m".to_string() } else { time::compact(d.secs) };
    format!("{incidents}, {down} down")
}

pub async fn monitor_detail(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let Some(m) = find_monitor(&state, user.id, id).await? else {
        return Ok(not_found("Monitor"));
    };
    let now = time::now();
    let has_data = m.last_checked_at.is_some();

    let db = &state.db;
    let created_at = m.created_at;
    let period = |days: i64| async move {
        let start = now - days * DAY;
        let d = stats::downtime(db, id, start, now).await?;
        let monitored = stats::monitored_secs(start, now, created_at);
        let uptime = if has_data { stats::uptime_percent(d, monitored) } else { None };
        Ok::<_, sqlx::Error>((d, monitored, uptime))
    };
    let (d24, _, u24) = period(1).await?;
    let (d7, _, u7) = period(7).await?;
    let (d30, mon30, u30) = period(30).await?;
    let (d365, _, u365) = period(365).await?;

    let periods = vec![
        PeriodStat { label: "Last 7 days", uptime: stats::format_percent(u7), detail: downtime_detail(d7), tone: tone(u7) },
        PeriodStat { label: "Last 30 days", uptime: stats::format_percent(u30), detail: downtime_detail(d30), tone: tone(u30) },
        PeriodStat { label: "Last 365 days", uptime: stats::format_percent(u365), detail: downtime_detail(d365), tone: tone(u365) },
    ];

    let bars = stats::hourly_bars(&state.db, user.id, Some(id), now)
        .await?
        .remove(&id)
        .unwrap_or_else(stats::empty_bars);

    let points: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT checked_at, response_ms FROM checks
         WHERE monitor_id = ? AND checked_at >= ? AND response_ms IS NOT NULL
         ORDER BY checked_at",
    )
    .bind(id)
    .bind(now - DAY)
    .fetch_all(&state.db)
    .await?;

    let incidents = sqlx::query_as::<_, (i64, Option<i64>, String, String)>(
        "SELECT started_at, resolved_at, reason, COALESCE(cause, '') FROM incidents
         WHERE monitor_id = ? ORDER BY started_at DESC LIMIT 6",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(started, resolved, reason, code)| IncidentRowView {
        ongoing: resolved.is_none(),
        tag: cause::tag(&code),
        label: cause::label(&code),
        reason,
        started: time::format_ts(started),
        duration: time::compact(resolved.unwrap_or(now) - started),
    })
    .collect();

    let (notify_email,): (String,) = sqlx::query_as("SELECT email FROM users WHERE id = ?")
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    let notifications = sqlx::query_as::<_, (String, String, i64, String)>(
        "SELECT kind, status, COALESCE(sent_at, created_at), COALESCE(last_error, '')
         FROM notifications WHERE monitor_id = ? ORDER BY id DESC LIMIT 4",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(kind, status, ts, note)| NotificationView {
        label: if kind == "down" { "Down alert" } else { "Recovery alert" },
        status,
        when: time::ago(ts),
        note,
    })
    .collect();

    let (state_class, state_label) = m.state();
    let state_detail = match state_class {
        "up" => format!("Currently up for {}", time::compact(m.state_age(now))),
        "down" => format!("Currently down for {}", time::compact(m.state_age(now))),
        "paused" => format!("Paused for {}", time::compact(m.state_age(now))),
        _ => "Waiting for the first check".into(),
    };

    let last_check = match m.last_checked_at {
        Some(ts) => time::ago(ts),
        None => "Never".into(),
    };
    let last_check_detail = match (m.last_status_code, m.last_response_ms) {
        (Some(code), Some(ms)) => format!("HTTP {code} · {ms} ms · every {}", short_interval(m.interval_secs)),
        _ => format!("Checked every {}", short_interval(m.interval_secs)),
    };

    render(DetailPage {
        shell: Shell::new(&user, "monitoring"),
        id,
        state: state_class,
        state_label,
        state_detail,
        enabled: m.enabled,
        last_error: if state_class == "down" { m.last_error.clone().unwrap_or_default() } else { String::new() },
        last_check,
        last_check_detail,
        uptime_24h: stats::format_percent(u24),
        detail_24h: downtime_detail(d24),
        bars,
        periods,
        mtbf: stats::format_mtbf(mon30, d30),
        chart: chart::response_chart(&points, now - DAY, now),
        incidents,
        notify_email,
        mail_enabled: state.config.smtp.is_some(),
        notifications,
        interval: time::interval_label(m.interval_secs),
        timeout: time::interval_label(m.timeout_secs),
        created: time::format_ts(m.created_at),
        self_path: format!("/monitors/{id}"),
        name: m.name,
        url: m.url,
    })
}

// ─────────────────────── Create / edit / delete monitors ───────────────────────

struct IntervalOption {
    value: i64,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "monitor_form.html")]
struct MonitorFormPage {
    shell: Shell,
    /// "" for a new monitor, or the id of the monitor being edited.
    edit_id: String,
    error: String,
    name: String,
    url: String,
    timeout_secs: i64,
    intervals: Vec<IntervalOption>,
}

#[derive(Deserialize)]
pub struct MonitorForm {
    name: String,
    url: String,
    interval_secs: i64,
    timeout_secs: i64,
}

impl MonitorFormPage {
    fn new(user: &CurrentUser, edit_id: String, error: String, form: &MonitorForm) -> Self {
        Self {
            shell: Shell::new(user, "monitoring"),
            edit_id,
            error,
            name: form.name.clone(),
            url: form.url.clone(),
            timeout_secs: form.timeout_secs,
            intervals: INTERVAL_OPTIONS
                .iter()
                .map(|&v| IntervalOption {
                    value: v,
                    label: time::interval_label(v),
                    selected: v == form.interval_secs,
                })
                .collect(),
        }
    }
}

/// Validate and tidy up the form. Returns an error message if invalid.
fn validate(form: &mut MonitorForm) -> Result<(), &'static str> {
    form.name = form.name.trim().to_string();
    form.url = form.url.trim().to_string();

    if form.name.is_empty() || form.name.chars().count() > 100 {
        return Err("Name is required (100 characters max).");
    }
    // Add https:// automatically if the user left it out.
    if !form.url.contains("://") {
        form.url = format!("https://{}", form.url);
    }
    match url::Url::parse(&form.url) {
        Ok(u) if (u.scheme() == "http" || u.scheme() == "https") && u.host().is_some() => {}
        _ => return Err("Invalid URL. Example: https://example.com"),
    }
    if !INTERVAL_OPTIONS.contains(&form.interval_secs) {
        return Err("Invalid check interval.");
    }
    if !(1..=60).contains(&form.timeout_secs) {
        return Err("Timeout must be between 1 and 60 seconds.");
    }
    Ok(())
}

pub async fn monitor_new(user: CurrentUser) -> AppResult<Response> {
    let empty = MonitorForm {
        name: String::new(),
        url: String::new(),
        interval_secs: 300,
        timeout_secs: 10,
    };
    render(MonitorFormPage::new(&user, String::new(), String::new(), &empty))
}

pub async fn monitor_create(
    State(state): State<AppState>,
    user: CurrentUser,
    Form(mut form): Form<MonitorForm>,
) -> AppResult<Response> {
    if let Err(e) = validate(&mut form) {
        return render(MonitorFormPage::new(&user, String::new(), e.into(), &form));
    }

    let now = time::now();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO monitors (user_id, name, url, interval_secs, timeout_secs, created_at, status_changed_at)
         VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(user.id)
    .bind(&form.name)
    .bind(&form.url)
    .bind(form.interval_secs)
    .bind(form.timeout_secs)
    .bind(now)
    .bind(now)
    .fetch_one(&state.db)
    .await?;

    Ok(Redirect::to(&format!("/monitors/{id}")).into_response())
}

pub async fn monitor_edit(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let Some(m) = find_monitor(&state, user.id, id).await? else {
        return Ok(not_found("Monitor"));
    };
    let form = MonitorForm {
        name: m.name,
        url: m.url,
        interval_secs: m.interval_secs,
        timeout_secs: m.timeout_secs,
    };
    render(MonitorFormPage::new(&user, id.to_string(), String::new(), &form))
}

pub async fn monitor_update(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Form(mut form): Form<MonitorForm>,
) -> AppResult<Response> {
    let Some(old) = find_monitor(&state, user.id, id).await? else {
        return Ok(not_found("Monitor"));
    };
    if let Err(e) = validate(&mut form) {
        return render(MonitorFormPage::new(&user, id.to_string(), e.into(), &form));
    }

    // If the URL changed, the old status no longer applies: start over.
    let url_changed = old.url != form.url;
    let now = time::now();
    sqlx::query(
        "UPDATE monitors SET name = ?, url = ?, interval_secs = ?, timeout_secs = ?,
             status = CASE WHEN ? THEN 'pending' ELSE status END,
             status_changed_at = CASE WHEN ? THEN ? ELSE status_changed_at END,
             last_checked_at = CASE WHEN ? THEN NULL ELSE last_checked_at END
         WHERE id = ? AND user_id = ?",
    )
    .bind(&form.name)
    .bind(&form.url)
    .bind(form.interval_secs)
    .bind(form.timeout_secs)
    .bind(url_changed)
    .bind(url_changed)
    .bind(now)
    .bind(url_changed)
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;

    if url_changed {
        // Close any incident still open for the old URL.
        sqlx::query(
            "UPDATE incidents SET resolved_at = ? WHERE monitor_id = ? AND resolved_at IS NULL",
        )
        .bind(now)
        .bind(id)
        .execute(&state.db)
        .await?;
    }

    Ok(Redirect::to(&format!("/monitors/{id}")).into_response())
}

/// Hidden `next` field: where to go back to after an action.
#[derive(Deserialize)]
pub struct NextForm {
    next: Option<String>,
}

pub async fn monitor_delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    sqlx::query("DELETE FROM monitors WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Redirect::to("/").into_response())
}

pub async fn monitor_toggle(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Form(form): Form<NextForm>,
) -> AppResult<Response> {
    // Pausing records when the pause began. Resuming resets the status to
    // 'pending' and schedules an immediate check.
    sqlx::query(
        "UPDATE monitors SET enabled = 1 - enabled,
             status = CASE WHEN enabled = 0 THEN 'pending' ELSE status END,
             status_changed_at = ?,
             last_checked_at = CASE WHEN enabled = 0 THEN NULL ELSE last_checked_at END
         WHERE id = ? AND user_id = ?",
    )
    .bind(time::now())
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    let next = safe_next(form.next.as_deref(), format!("/monitors/{id}"));
    Ok(Redirect::to(&next).into_response())
}

pub async fn monitor_check_now(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Form(form): Form<NextForm>,
) -> AppResult<Response> {
    // Clear last_checked_at: the checker will pick it up within ~5 seconds.
    sqlx::query(
        "UPDATE monitors SET last_checked_at = NULL WHERE id = ? AND user_id = ? AND enabled = 1",
    )
    .bind(id)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    let next = safe_next(form.next.as_deref(), format!("/monitors/{id}"));
    Ok(Redirect::to(&next).into_response())
}
