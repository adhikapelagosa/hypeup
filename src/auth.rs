//! Authentication: password hashing, login sessions, and the `CurrentUser` extractor.

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    extract::FromRequestParts,
    http::request::Parts,
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use sqlx::SqlitePool;

use crate::{AppState, time};

pub const SESSION_COOKIE: &str = "hypeup_session";
const SESSION_DAYS: i64 = 30;

/// Hash a password with Argon2id. Hashing is deliberately slow (against
/// brute force), so it runs on a separate thread to avoid blocking the server.
pub async fn hash_password(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
            .map_err(|e| anyhow::anyhow!("failed to hash password: {e}"))
    })
    .await?
}

pub async fn verify_password(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false)
}

/// Random 256-bit session token, hex encoded.
fn new_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Create a new session in the database and return its cookie.
pub async fn create_session(
    db: &SqlitePool,
    user_id: i64,
    secure: bool,
) -> anyhow::Result<Cookie<'static>> {
    let token = new_token();
    let expires_at = time::now() + SESSION_DAYS * 86400;

    sqlx::query("INSERT INTO sessions (token, user_id, expires_at) VALUES (?, ?, ?)")
        .bind(&token)
        .bind(user_id)
        .bind(expires_at)
        .execute(db)
        .await?;

    // Clean up expired sessions while we're here.
    sqlx::query("DELETE FROM sessions WHERE expires_at < ?")
        .bind(time::now())
        .execute(db)
        .await?;

    Ok(Cookie::build((SESSION_COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::days(SESSION_DAYS))
        .build())
}

pub async fn delete_session(db: &SqlitePool, token: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE token = ?")
        .bind(token)
        .execute(db)
        .await?;
    Ok(())
}

/// The signed-in user.
///
/// Add `user: CurrentUser` as a handler parameter and that page can only be
/// opened after signing in. Visitors who are not signed in are redirected
/// to /login.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CurrentUser {
    pub id: i64,
    pub name: String,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let Some(token) = jar.get(SESSION_COOKIE).map(|c| c.value().to_string()) else {
            return Err(Redirect::to("/login").into_response());
        };

        let user = sqlx::query_as::<_, CurrentUser>(
            "SELECT u.id, u.name
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token = ? AND s.expires_at > ?",
        )
        .bind(token)
        .bind(time::now())
        .fetch_optional(&state.db)
        .await;

        match user {
            Ok(Some(user)) => Ok(user),
            Ok(None) => Err(Redirect::to("/login").into_response()),
            Err(e) => {
                tracing::error!("failed to read session: {e}");
                Err(Redirect::to("/login").into_response())
            }
        }
    }
}
