//! HypeUp — a multi-account uptime monitor.
//!
//! The program runs two things at once:
//! 1. A web dashboard (Axum) for signing in and managing monitors.
//! 2. A background checker that checks every website periodically.

mod auth;
mod cause;
mod chart;
mod checker;
mod config;
mod error;
mod handlers;
mod notify;
mod stats;
mod time;

use std::str::FromStr;
use std::sync::Arc;

use axum::{
    Router,
    routing::{get, post},
};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::config::Config;

/// Data shared with every web handler.
/// `Clone` is cheap here: SqlitePool and Arc only copy a pointer.
#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Load the .env file (if present) into environment variables.
    // A missing file is fine; a broken one is reported instead of ignored.
    if let Err(e) = dotenvy::dotenv()
        && !e.not_found()
    {
        anyhow::bail!("could not read .env: {e}");
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "hypeup=info".into()),
        )
        // Colours only in a terminal; plain text for journalctl and log files.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();

    let config = Config::from_env()?;
    time::set_display_offset(config.display_utc_offset);

    // Make sure the folder for the database file exists.
    if let Some(path) = config.database_url.strip_prefix("sqlite://")
        && let Some(dir) = std::path::Path::new(path).parent()
    {
        std::fs::create_dir_all(dir)?;
    }

    let connect_options = SqliteConnectOptions::from_str(&config.database_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    let db = SqlitePoolOptions::new()
        .max_connections(10)
        .connect_with(connect_options)
        .await?;

    // Run migrations (the migrations/ folder is embedded into the binary).
    sqlx::migrate!("./migrations").run(&db).await?;

    // Start the checker, the email sender and the old-data cleanup as background tasks.
    tokio::spawn(checker::run(db.clone(), config.connectivity_urls.clone()));
    tokio::spawn(notify::run(db.clone(), config.clone()));
    tokio::spawn(checker::cleanup_loop(db.clone(), config.retention_days));

    let bind_addr = config.bind_addr.clone();
    let state = AppState {
        db,
        config: Arc::new(config),
    };

    let app = Router::new()
        .route("/", get(handlers::monitor_list))
        .route("/incidents", get(handlers::incident_list))
        .route("/login", get(handlers::login_page).post(handlers::login_submit))
        .route(
            "/register",
            get(handlers::register_page).post(handlers::register_submit),
        )
        .route("/logout", post(handlers::logout))
        .route("/monitors/new", get(handlers::monitor_new))
        .route("/monitors", post(handlers::monitor_create))
        .route("/monitors/{id}", get(handlers::monitor_detail))
        .route(
            "/monitors/{id}/edit",
            get(handlers::monitor_edit).post(handlers::monitor_update),
        )
        .route("/monitors/{id}/delete", post(handlers::monitor_delete))
        .route("/monitors/{id}/toggle", post(handlers::monitor_toggle))
        .route("/monitors/{id}/check", post(handlers::monitor_check_now))
        .route("/static/{name}", get(handlers::static_file))
        // Browsers ask for /favicon.ico by themselves; answer with the PNG.
        .route(
            "/favicon.ico",
            get(|| handlers::static_file(axum::extract::Path("favicon.png".into()))),
        )
        .route("/healthz", get(|| async { "ok" }))
        // Sidebar sections that are not built yet: status-pages, sla,
        // maintenance, team, integrations.
        .route("/{section}", get(handlers::under_preparation))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    tracing::info!("HypeUp is running at http://{bind_addr}");
    axum::serve(listener, app).await?;

    Ok(())
}
