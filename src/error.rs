//! Error type for web handlers.
//!
//! With `AppError`, handlers can use the `?` operator on any error
//! (database, template, etc). The error is logged and the visitor
//! gets a "500" page.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

pub struct AppError(anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!("internal error: {:#}", self.0);
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong on the server. Please try again.",
        )
            .into_response()
    }
}

// Any error that can be converted into anyhow::Error automatically becomes an AppError.
impl<E> From<E> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

pub type AppResult<T> = Result<T, AppError>;
