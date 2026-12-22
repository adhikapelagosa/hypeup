//! Incident log: every incident across the user's monitors.

use askama::Template;
use axum::{
    extract::{Query, State},
    response::Response,
};
use serde::Deserialize;

use super::{Shell, render};
use crate::{AppState, auth::CurrentUser, cause, error::AppResult, time};

const PAGE_SIZE: i64 = 50;

#[derive(Deserialize, Default)]
pub struct IncidentQuery {
    q: Option<String>,
    status: Option<String>,
    sort: Option<String>,
    monitor: Option<i64>,
    page: Option<i64>,
}

impl IncidentQuery {
    /// Build a link to this page with some parameters changed.
    fn link(&self, status: &str, page: i64, monitor: Option<i64>) -> String {
        let mut s = url::form_urlencoded::Serializer::new(String::new());
        if let Some(q) = self.q.as_deref().filter(|q| !q.trim().is_empty()) {
            s.append_pair("q", q.trim());
        }
        if status != "all" {
            s.append_pair("status", status);
        }
        if let Some(sort) = self.sort.as_deref().filter(|s| *s != "newest") {
            s.append_pair("sort", sort);
        }
        if let Some(id) = monitor {
            s.append_pair("monitor", &id.to_string());
        }
        if page > 1 {
            s.append_pair("page", &page.to_string());
        }
        let query = s.finish();
        if query.is_empty() {
            "/incidents".into()
        } else {
            format!("/incidents?{query}")
        }
    }
}

#[derive(sqlx::FromRow)]
struct IncidentRow {
    monitor_id: i64,
    monitor_name: String,
    started_at: i64,
    resolved_at: Option<i64>,
    reason: String,
    cause: String,
}

struct IncidentView {
    monitor_id: i64,
    monitor_name: String,
    ongoing: bool,
    tag: String,
    label: String,
    reason: String,
    started: String,
    resolved: String,
    duration: String,
}

struct Tab {
    label: &'static str,
    count: i64,
    href: String,
    active: bool,
}

#[derive(Template)]
#[template(path = "incidents.html")]
struct IncidentsPage {
    shell: Shell,
    incidents: Vec<IncidentView>,
    tabs: Vec<Tab>,
    q: String,
    status: String,
    newest_first: bool,
    monitor_id: String,
    monitor_name: String,
    clear_monitor_href: String,
    page: i64,
    pages: i64,
    prev_href: String,
    next_href: String,
    total: i64,
}

// Shared WHERE clause. Parameters: ?1 user id, ?2 search pattern or NULL,
// ?3 monitor id or NULL.
const BASE_WHERE: &str = "m.user_id = ?1
    AND (?2 IS NULL OR m.name LIKE ?2 OR m.url LIKE ?2)
    AND (?3 IS NULL OR i.monitor_id = ?3)";

pub async fn incident_list(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<IncidentQuery>,
) -> AppResult<Response> {
    let now = time::now();
    let q = query.q.clone().unwrap_or_default().trim().to_string();
    let pattern = (!q.is_empty()).then(|| format!("%{q}%"));
    let status = match query.status.as_deref() {
        Some("ongoing") => "ongoing",
        Some("resolved") => "resolved",
        _ => "all",
    };
    let newest_first = query.sort.as_deref() != Some("oldest");

    // Counts per status (respecting search and monitor filters).
    let (count_all, count_ongoing): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*), COALESCE(SUM(i.resolved_at IS NULL), 0)
         FROM incidents i JOIN monitors m ON m.id = i.monitor_id WHERE {BASE_WHERE}"
    )))
    .bind(user.id)
    .bind(&pattern)
    .bind(query.monitor)
    .fetch_one(&state.db)
    .await?;
    let count_resolved = count_all - count_ongoing;

    let total = match status {
        "ongoing" => count_ongoing,
        "resolved" => count_resolved,
        _ => count_all,
    };
    let pages = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = query.page.unwrap_or(1).clamp(1, pages);

    let status_clause = match status {
        "ongoing" => "AND i.resolved_at IS NULL",
        "resolved" => "AND i.resolved_at IS NOT NULL",
        _ => "",
    };
    let order = if newest_first { "DESC" } else { "ASC" };
    let rows = sqlx::query_as::<_, IncidentRow>(sqlx::AssertSqlSafe(format!(
        "SELECT i.monitor_id, m.name AS monitor_name, i.started_at, i.resolved_at,
                i.reason, COALESCE(i.cause, '') AS cause
         FROM incidents i JOIN monitors m ON m.id = i.monitor_id
         WHERE {BASE_WHERE} {status_clause}
         ORDER BY i.started_at {order}, i.id {order}
         LIMIT ?4 OFFSET ?5"
    )))
    .bind(user.id)
    .bind(&pattern)
    .bind(query.monitor)
    .bind(PAGE_SIZE)
    .bind((page - 1) * PAGE_SIZE)
    .fetch_all(&state.db)
    .await?;

    let incidents = rows
        .into_iter()
        .map(|r| IncidentView {
            monitor_id: r.monitor_id,
            monitor_name: r.monitor_name,
            ongoing: r.resolved_at.is_none(),
            tag: cause::tag(&r.cause),
            label: cause::label(&r.cause),
            reason: r.reason,
            started: time::format_ts(r.started_at),
            resolved: r.resolved_at.map(time::format_ts).unwrap_or_else(|| "—".into()),
            duration: time::compact(r.resolved_at.unwrap_or(now) - r.started_at),
        })
        .collect();

    // Name of the monitor being filtered on, if any.
    let monitor_name = match query.monitor {
        Some(id) => sqlx::query_as::<_, (String,)>("SELECT name FROM monitors WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?
            .map(|(n,)| n)
            .unwrap_or_default(),
        None => String::new(),
    };

    let tabs = [
        ("All", "all", count_all),
        ("Ongoing", "ongoing", count_ongoing),
        ("Resolved", "resolved", count_resolved),
    ]
    .into_iter()
    .map(|(label, value, count)| Tab {
        label,
        count,
        href: query.link(value, 1, query.monitor),
        active: value == status,
    })
    .collect();

    render(IncidentsPage {
        shell: Shell::new(&user, "incidents"),
        incidents,
        tabs,
        q,
        status: status.to_string(),
        newest_first,
        monitor_id: query.monitor.map(|id| id.to_string()).unwrap_or_default(),
        monitor_name,
        clear_monitor_href: query.link(status, 1, None),
        prev_href: if page > 1 { query.link(status, page - 1, query.monitor) } else { String::new() },
        next_href: if page < pages { query.link(status, page + 1, query.monitor) } else { String::new() },
        page,
        pages,
        total,
    })
}
