//! Sign in, sign up and sign out.

use askama::Template;
use axum::{
    Form,
    extract::State,
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::{CookieJar, cookie::Cookie};
use serde::Deserialize;

use super::render;
use crate::{
    AppState,
    auth::{self, SESSION_COOKIE},
    error::AppResult,
    time,
};

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    error: String,
    email: String,
    allow_registration: bool,
}

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterPage {
    error: String,
    name: String,
    email: String,
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    name: String,
    email: String,
    password: String,
    password_confirm: String,
}

pub async fn login_page(State(state): State<AppState>) -> AppResult<Response> {
    render(LoginPage {
        error: String::new(),
        email: String::new(),
        allow_registration: state.config.allow_registration,
    })
}

pub async fn login_submit(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> AppResult<Response> {
    let email = form.email.trim().to_lowercase();

    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE email = ?")
            .bind(&email)
            .fetch_optional(&state.db)
            .await?;

    let user_id = match row {
        Some((id, hash)) => auth::verify_password(form.password, hash).await.then_some(id),
        None => None,
    };
    let Some(user_id) = user_id else {
        return render(LoginPage {
            error: "Incorrect email or password.".into(),
            email,
            allow_registration: state.config.allow_registration,
        });
    };

    let cookie = auth::create_session(&state.db, user_id, state.config.cookie_secure).await?;
    Ok((jar.add(cookie), Redirect::to("/")).into_response())
}

pub async fn register_page(State(state): State<AppState>) -> AppResult<Response> {
    if !state.config.allow_registration {
        return Ok(Redirect::to("/login").into_response());
    }
    render(RegisterPage {
        error: String::new(),
        name: String::new(),
        email: String::new(),
    })
}

pub async fn register_submit(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<RegisterForm>,
) -> AppResult<Response> {
    if !state.config.allow_registration {
        return Ok(Redirect::to("/login").into_response());
    }

    let name = form.name.trim().to_string();
    let email = form.email.trim().to_lowercase();

    let error = if name.is_empty() || name.chars().count() > 100 {
        Some("Name is required (100 characters max).")
    } else if !email.contains('@') || email.len() > 200 {
        Some("Invalid email address.")
    } else if form.password.chars().count() < 8 {
        Some("Password must be at least 8 characters.")
    } else if form.password != form.password_confirm {
        Some("Passwords do not match.")
    } else {
        None
    };

    let exists: Option<(i64,)> = sqlx::query_as("SELECT id FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(&state.db)
        .await?;
    let error = error.or(exists.map(|_| "This email is already registered."));

    if let Some(error) = error {
        return render(RegisterPage {
            error: error.into(),
            name,
            email,
        });
    }

    let hash = auth::hash_password(form.password).await?;
    let (user_id,): (i64,) = sqlx::query_as(
        "INSERT INTO users (name, email, password_hash, created_at)
         VALUES (?, ?, ?, ?) RETURNING id",
    )
    .bind(&name)
    .bind(&email)
    .bind(&hash)
    .bind(time::now())
    .fetch_one(&state.db)
    .await?;

    let cookie = auth::create_session(&state.db, user_id, state.config.cookie_secure).await?;
    Ok((jar.add(cookie), Redirect::to("/")).into_response())
}

pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> AppResult<Response> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        auth::delete_session(&state.db, c.value()).await?;
    }
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/"));
    Ok((jar, Redirect::to("/login")).into_response())
}
