//! Web handlers, grouped by area:
//! - `account`   — sign in, sign up, sign out
//! - `monitors`  — monitor list, detail page, create/edit/delete actions
//! - `incidents` — incident log
//!
//! Each handler loads data, turns it into display-ready "view" structs, and
//! renders an Askama template from the templates/ folder.

mod account;
mod incidents;
mod monitors;

pub use account::*;
pub use incidents::*;
pub use monitors::*;

use askama::Template;
use axum::{
    extract::Path,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};

use crate::{auth::CurrentUser, error::AppResult};

/// Data every page inside the app layout needs (sidebar + user card).
pub struct Shell {
    pub user_name: String,
    pub initials: String,
    /// Which sidebar item is active, e.g. "monitoring".
    pub nav: &'static str,
}

impl Shell {
    pub fn new(user: &CurrentUser, nav: &'static str) -> Self {
        let initials: String = user
            .name
            .split_whitespace()
            .filter_map(|word| word.chars().next())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect();
        Self {
            user_name: user.name.clone(),
            initials: if initials.is_empty() { "?".into() } else { initials },
            nav,
        }
    }
}

pub(crate) fn render(t: impl Template) -> AppResult<Response> {
    Ok(Html(t.render()?).into_response())
}

pub(crate) fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{what} not found")).into_response()
}

/// Only allow redirects back to a local path (never to another site).
pub(crate) fn safe_next(next: Option<&str>, fallback: String) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') => n.to_string(),
        _ => fallback,
    }
}

/// Serve the static files embedded into the binary at compile time.
pub async fn static_file(Path(name): Path<String>) -> Response {
    let (content_type, body): (&str, &'static [u8]) = match name.as_str() {
        "style.css" => ("text/css; charset=utf-8", include_bytes!("../../static/style.css")),
        "logo-dark.svg" => ("image/svg+xml", include_bytes!("../../static/logo-dark.svg")),
        "logo-white.svg" => ("image/svg+xml", include_bytes!("../../static/logo-white.svg")),
        "favicon.svg" => ("image/svg+xml", include_bytes!("../../static/favicon.svg")),
        "favicon.png" => ("image/png", include_bytes!("../../static/favicon.png")),
        "geist.woff2" => ("font/woff2", include_bytes!("../../static/geist.woff2")),
        _ => return not_found("File"),
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

#[derive(Template)]
#[template(path = "under_preparation.html")]
struct UnderPreparationPage {
    shell: Shell,
    title: &'static str,
    description: &'static str,
}

/// Placeholder page for sidebar sections that are not built yet.
pub async fn under_preparation(user: CurrentUser, Path(section): Path<String>) -> AppResult<Response> {
    let (nav, title, description) = match section.as_str() {
        "status-pages" => (
            "status-pages",
            "Status pages",
            "Public pages that show your visitors whether your websites are up.",
        ),
        "sla" => (
            "sla",
            "SLA",
            "Uptime reports per month, ready to share with your clients.",
        ),
        "maintenance" => (
            "maintenance",
            "Maintenance",
            "Plan maintenance windows so planned downtime doesn't count as an incident.",
        ),
        "team" => (
            "team",
            "Team members",
            "Invite colleagues to view or manage your monitors.",
        ),
        "integrations" => (
            "integrations",
            "Integrations & API",
            "Get alerts on Telegram, email and more, or manage monitors through an API.",
        ),
        _ => return Ok(not_found("Page")),
    };
    render(UnderPreparationPage {
        shell: Shell::new(&user, nav),
        title,
        description,
    })
}
