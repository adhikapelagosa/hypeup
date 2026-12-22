//! Email notifications.
//!
//! The checker writes a row to the `notifications` table (the "outbox") in
//! the same transaction that opens or resolves an incident. This module
//! delivers those rows:
//!
//! - one "down" email when an incident starts, one "up" email when it ends;
//! - emails for the same monitor go out in order (never "up" before "down");
//! - failed deliveries are retried with a growing delay, and survive restarts;
//! - a "down" email that is still waiting when the website is already back
//!   is skipped: the "up" email tells the whole story.

use std::time::Duration;

use askama::Template;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, MultiPart},
    transport::smtp::authentication::Credentials,
};
use sqlx::SqlitePool;

use crate::{
    cause,
    config::{Config, SmtpConfig, SmtpSecurity},
    time,
};

/// How often the outbox is checked for emails to send.
const TICK: Duration = Duration::from_secs(10);
/// Emails handled per tick.
const BATCH: i64 = 20;
/// Give up after this many failed attempts (about 5 hours in total).
const MAX_ATTEMPTS: i64 = 10;

#[derive(sqlx::FromRow)]
struct Pending {
    id: i64,
    kind: String,
    attempts: i64,
    user_name: String,
    user_email: String,
    monitor_id: i64,
    monitor_name: String,
    monitor_url: String,
    started_at: i64,
    resolved_at: Option<i64>,
    reason: String,
    cause: String,
}

/// The HTML part of an email.
#[derive(Template)]
#[template(path = "email.html")]
struct EmailHtml<'a> {
    preheader: &'a str,
    /// "down" or "up": picks the colour.
    tone: &'a str,
    title: &'a str,
    intro: &'a str,
    rows: &'a [(&'static str, String)],
    button_url: &'a str,
}

struct Email {
    subject: String,
    text: String,
    html: String,
}

pub async fn run(db: SqlitePool, config: Config) {
    let transport = match config.smtp.as_ref().map(build_transport).transpose() {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("email disabled, invalid SMTP settings: {e:#}");
            None
        }
    };
    match &config.smtp {
        Some(s) if transport.is_some() => {
            tracing::info!("email notifications on (SMTP {}:{})", s.host, s.port)
        }
        _ => tracing::warn!("email notifications off: SMTP_HOST is not set"),
    }

    let mut ticker = tokio::time::interval(TICK);
    loop {
        ticker.tick().await;
        if let Err(e) = tick(&db, &config, transport.as_ref()).await {
            tracing::error!("notification sender failed: {e:#}");
        }
    }
}

fn build_transport(smtp: &SmtpConfig) -> anyhow::Result<AsyncSmtpTransport<Tokio1Executor>> {
    let builder = match smtp.security {
        SmtpSecurity::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&smtp.host)?,
        SmtpSecurity::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&smtp.host)?,
        SmtpSecurity::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&smtp.host),
    };
    let mut builder = builder.port(smtp.port).timeout(Some(Duration::from_secs(20)));
    if !smtp.username.is_empty() {
        builder = builder.credentials(Credentials::new(smtp.username.clone(), smtp.password.clone()));
    }
    // Fail early on a malformed sender address.
    smtp.from.parse::<Mailbox>()?;
    Ok(builder.build())
}

async fn tick(
    db: &SqlitePool,
    config: &Config,
    transport: Option<&AsyncSmtpTransport<Tokio1Executor>>,
) -> anyhow::Result<()> {
    let now = time::now();
    // Oldest first, and never pass an older unsent email of the same monitor.
    let pending = sqlx::query_as::<_, Pending>(
        "SELECT n.id, n.kind, n.attempts,
                u.name AS user_name, u.email AS user_email,
                m.id AS monitor_id, m.name AS monitor_name, m.url AS monitor_url,
                i.started_at, i.resolved_at, i.reason, COALESCE(i.cause, '') AS cause
         FROM notifications n
         JOIN users u ON u.id = n.user_id
         JOIN monitors m ON m.id = n.monitor_id
         JOIN incidents i ON i.id = n.incident_id
         WHERE n.status = 'pending' AND n.next_attempt_at <= ?
           AND NOT EXISTS (
               SELECT 1 FROM notifications o
               WHERE o.monitor_id = n.monitor_id AND o.status = 'pending' AND o.id < n.id)
         ORDER BY n.id
         LIMIT ?",
    )
    .bind(now)
    .bind(BATCH)
    .fetch_all(db)
    .await?;

    for n in pending {
        let Some(transport) = transport else {
            tracing::warn!("{} email for {} not sent: SMTP is not configured", n.kind, n.monitor_name);
            finish(db, n.id, "skipped", Some("Email is not configured (SMTP_HOST)")).await?;
            continue;
        };
        if n.kind == "down" && n.resolved_at.is_some() {
            finish(db, n.id, "skipped", Some("Website was already back up; the recovery email covers it")).await?;
            continue;
        }

        let email = compose(&n, &config.app_url)?;
        match send(transport, config, &n, email).await {
            Ok(()) => {
                finish(db, n.id, "sent", None).await?;
                tracing::info!("sent {} email for {} (notification #{})", n.kind, n.monitor_name, n.id);
            }
            Err((message, permanent)) => {
                let attempts = n.attempts + 1;
                if permanent || attempts >= MAX_ATTEMPTS {
                    tracing::error!("giving up on notification #{}: {message}", n.id);
                    sqlx::query(
                        "UPDATE notifications SET status = 'failed', attempts = ?, last_error = ? WHERE id = ?",
                    )
                    .bind(attempts)
                    .bind(&message)
                    .bind(n.id)
                    .execute(db)
                    .await?;
                } else {
                    let delay = retry_delay(attempts);
                    tracing::warn!("notification #{} failed, retrying in {delay}s: {message}", n.id);
                    sqlx::query(
                        "UPDATE notifications SET attempts = ?, last_error = ?, next_attempt_at = ? WHERE id = ?",
                    )
                    .bind(attempts)
                    .bind(&message)
                    .bind(time::now() + delay)
                    .bind(n.id)
                    .execute(db)
                    .await?;
                }
            }
        }
    }
    Ok(())
}

/// Seconds to wait after the given number of failed attempts.
fn retry_delay(attempts: i64) -> i64 {
    match attempts {
        1 => 60,
        2 => 120,
        3 => 300,
        4 => 600,
        5 => 1800,
        _ => 3600,
    }
}

async fn finish(db: &SqlitePool, id: i64, status: &str, note: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE notifications SET status = ?, sent_at = ?, last_error = ? WHERE id = ?")
        .bind(status)
        .bind(time::now())
        .bind(note)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Send one email. On failure returns the message and whether retrying is pointless.
async fn send(
    transport: &AsyncSmtpTransport<Tokio1Executor>,
    config: &Config,
    n: &Pending,
    email: Email,
) -> Result<(), (String, bool)> {
    let from: Mailbox = config
        .smtp
        .as_ref()
        .map(|s| s.from.as_str())
        .unwrap_or_default()
        .parse()
        .map_err(|e| (format!("invalid MAIL_FROM: {e}"), true))?;
    let to = Mailbox::new(
        Some(n.user_name.clone()),
        n.user_email.parse().map_err(|e| (format!("invalid recipient: {e}"), true))?,
    );
    let message = Message::builder()
        .from(from)
        .to(to)
        .subject(email.subject)
        .multipart(MultiPart::alternative_plain_html(email.text, email.html))
        .map_err(|e| (format!("could not build email: {e}"), true))?;

    transport
        .send(message)
        .await
        .map(|_| ())
        .map_err(|e| (e.to_string(), e.is_permanent()))
}

fn compose(n: &Pending, app_url: &str) -> anyhow::Result<Email> {
    let link = format!("{app_url}/monitors/{}", n.monitor_id);
    let zone = time::zone_label();
    let cause = format!("{} — {}", cause::label(&n.cause), n.reason);

    let (subject, tone, title, intro, rows) = if n.kind == "down" {
        (
            format!("[HypeUp] {} is down", n.monitor_name),
            "down",
            format!("{} is down", n.monitor_name),
            "HypeUp could not reach your website. We will email you again as soon as it is back up."
                .to_string(),
            vec![
                ("Website", n.monitor_url.clone()),
                ("Root cause", cause),
                ("Down since", format!("{} ({zone})", time::format_ts(n.started_at))),
            ],
        )
    } else {
        let resolved = n.resolved_at.unwrap_or(n.started_at);
        (
            format!("[HypeUp] {} is back up", n.monitor_name),
            "up",
            format!("{} is back up", n.monitor_name),
            format!(
                "Your website is reachable again after {} of downtime.",
                time::compact(resolved - n.started_at)
            ),
            vec![
                ("Website", n.monitor_url.clone()),
                ("Root cause", cause),
                ("Down since", format!("{} ({zone})", time::format_ts(n.started_at))),
                ("Back up at", format!("{} ({zone})", time::format_ts(resolved))),
                ("Downtime", time::compact(resolved - n.started_at)),
            ],
        )
    };

    let mut text = format!("{title}\n\n{intro}\n\n");
    for (label, value) in &rows {
        text.push_str(&format!("{label}: {value}\n"));
    }
    text.push_str(&format!("\nView monitor: {link}\n\n— HypeUp\n"));

    let html = EmailHtml {
        preheader: &intro,
        tone,
        title: &title,
        intro: &intro,
        rows: &rows,
        button_url: &link,
    }
    .render()?;

    Ok(Email { subject, text, html })
}
