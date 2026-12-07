//! Error kinds shared by domain modules and mapped to HTTP status codes by the web layer.

use std::collections::BTreeMap;
use std::fmt;

/// Field-level input problems, keyed by field name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validation(pub BTreeMap<String, String>);

impl Validation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, field: &str, msg: impl Into<String>) {
        self.0.insert(field.to_string(), msg.into());
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns `Err(AppError::Validation)` when any problem was recorded.
    pub fn into_result(self) -> Result<(), AppError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(AppError::Validation(self))
        }
    }
}

impl fmt::Display for Validation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        write!(f, "invalid input: {}", parts.join("; "))
    }
}

/// Application error. `NotFound` also covers rows owned by another user.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found")]
    NotFound,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("{0}")]
    Validation(Validation),
    #[error("timeout")]
    Timeout,
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    /// A single-field validation error.
    pub fn invalid(field: &str, msg: impl Into<String>) -> Self {
        let mut v = Validation::new();
        v.add(field, msg);
        AppError::Validation(v)
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        AppError::Conflict(msg.into())
    }

    pub fn is_validation(&self) -> bool {
        matches!(self, AppError::Validation(_))
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => AppError::NotFound,
            other => AppError::Internal(anyhow::Error::new(other)),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Internal(anyhow::Error::new(e))
    }
}

/// PostgreSQL error code of `e`, if it is a database error.
pub fn pg_code(e: &sqlx::Error) -> Option<String> {
    match e {
        sqlx::Error::Database(d) => d.code().map(|c| c.to_string()),
        _ => None,
    }
}

pub fn is_unique_violation(e: &sqlx::Error) -> bool {
    pg_code(e).as_deref() == Some("23505")
}

pub fn is_fk_violation(e: &sqlx::Error) -> bool {
    pg_code(e).as_deref() == Some("23503")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_message_is_sorted() {
        let mut v = Validation::new();
        v.add("b", "two");
        v.add("a", "one");
        assert_eq!(v.to_string(), "invalid input: a: one; b: two");
        assert!(v.into_result().is_err());
        assert!(Validation::new().into_result().is_ok());
    }
}
