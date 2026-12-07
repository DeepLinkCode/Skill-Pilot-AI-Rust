//! Responses: HTML rendering, HTMX-aware redirects and toasts, error mapping and forms.

use std::collections::HashMap;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use maud::Markup;

use crate::apperr::AppError;

pub fn is_htmx(h: &HeaderMap) -> bool {
    h.get("hx-request").is_some_and(|v| v == "true")
}

pub fn is_api(path: &str) -> bool {
    path.starts_with("/api/")
}

pub fn html(code: StatusCode, m: Markup) -> Response {
    (code, Html(m.into_string())).into_response()
}

/// HX-Trigger JSON with non-ASCII escaped (browsers read header values as Latin-1).
pub fn toast_header(msg: &str, level: &str) -> String {
    let json = serde_json::json!({ "toast": { "msg": msg, "level": level } }).to_string();
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

pub fn with_toast(mut r: Response, msg: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(&toast_header(msg, "info")) {
        r.headers_mut().insert("hx-trigger", v);
    }
    r
}

/// The browser goes to `path`; HTMX requests get HX-Redirect.
pub fn redirect(h: &HeaderMap, path: &str) -> Response {
    if is_htmx(h) {
        let mut r = StatusCode::NO_CONTENT.into_response();
        if let Ok(v) = HeaderValue::from_str(path) {
            r.headers_mut().insert("hx-redirect", v);
        }
        r
    } else {
        Redirect::to(path).into_response()
    }
}

/// Non-HTMX form posts return to the referring page (same host only) with a flash message.
pub fn back(h: &HeaderMap, fallback: &str, msg: &str) -> Response {
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mut target = h
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .and_then(|r| url::Url::parse(r).ok())
        .filter(|u| {
            u.host_str()
                .map(|x| {
                    u.port()
                        .map(|p| format!("{x}:{p}"))
                        .unwrap_or_else(|| x.into())
                })
                .as_deref()
                == Some(host)
                && !u.path().is_empty()
        })
        .map(|u| u.path().to_string())
        .unwrap_or_else(|| fallback.to_string());
    if !msg.is_empty() {
        target.push_str(&format!(
            "?flash={}",
            url::form_urlencoded::byte_serialize(msg.as_bytes()).collect::<String>()
        ));
    }
    Redirect::to(&target).into_response()
}

/// Maps domain errors to status codes and safe messages; details go to the log only.
pub fn status_for(err: &AppError, path: &str) -> (StatusCode, String) {
    match err {
        AppError::Validation(v) => (StatusCode::UNPROCESSABLE_ENTITY, v.to_string()),
        AppError::NotFound => (StatusCode::NOT_FOUND, "Not found.".into()),
        AppError::Conflict(m) => (StatusCode::CONFLICT, m.clone()),
        AppError::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            "The request took too long. Please try again.".into(),
        ),
        AppError::Internal(e) => {
            tracing::error!(%path, err = %e, "request failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong on our side. Please try again.".into(),
            )
        }
    }
}

/// Per-request context for error responses.
pub struct Ctx {
    pub path: String,
    pub method: axum::http::Method,
    pub headers: HeaderMap,
    pub theme: String,
}

impl Ctx {
    pub fn htmx(&self) -> bool {
        is_htmx(&self.headers)
    }

    /// JSON for the API, an error toast for HTMX, an error page or flash redirect otherwise.
    pub fn fail(&self, err: AppError) -> Response {
        let (code, msg) = status_for(&err, &self.path);
        if is_api(&self.path) {
            return (code, axum::Json(serde_json::json!({ "error": msg }))).into_response();
        }
        if self.htmx() {
            let mut r = code.into_response();
            if let Ok(v) = HeaderValue::from_str(&toast_header(&msg, "error")) {
                r.headers_mut().insert("hx-trigger", v);
            }
            r.headers_mut()
                .insert("hx-reswap", HeaderValue::from_static("none"));
            return r;
        }
        if self.method == axum::http::Method::GET {
            return error_page(&self.theme, code, &msg);
        }
        back(&self.headers, "/", &msg)
    }
}

pub fn error_page(theme: &str, code: StatusCode, msg: &str) -> Response {
    let mut r = html(
        code,
        super::views::layout::error_page(
            theme,
            code.as_u16(),
            code.canonical_reason().unwrap_or("Error"),
            msg,
        ),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// URL-encoded form fields, keeping repeated keys.
#[derive(Debug, Default, Clone)]
pub struct Form(pub HashMap<String, Vec<String>>);

impl Form {
    pub fn parse(body: &[u8]) -> Self {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for (k, v) in url::form_urlencoded::parse(body) {
            m.entry(k.into_owned()).or_default().push(v.into_owned());
        }
        Form(m)
    }

    pub fn get(&self, k: &str) -> &str {
        self.0
            .get(k)
            .and_then(|v| v.first())
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn all(&self, k: &str) -> &[String] {
        self.0.get(k).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn int(&self, k: &str, default: i64) -> Result<i64, AppError> {
        let v = self.get(k).trim();
        if v.is_empty() {
            return Ok(default);
        }
        v.parse()
            .map_err(|_| AppError::invalid(k, "must be a whole number"))
    }

    pub fn float(&self, k: &str) -> Result<f64, AppError> {
        let v = self.get(k).trim();
        if v.is_empty() {
            return Ok(0.0);
        }
        v.parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .ok_or_else(|| AppError::invalid(k, "must be a number"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_is_ascii() {
        let h = toast_header("Goal changed — gaps recalculated", "info");
        assert!(h.is_ascii());
        assert!(h.contains("\\u2014"));
    }

    #[test]
    fn form_parsing() {
        let f = Form::parse(b"skill_id=1&skill_id=2&years=1.5&name=a+b");
        assert_eq!(f.all("skill_id"), ["1", "2"]);
        assert_eq!(f.float("years").unwrap(), 1.5);
        assert_eq!(f.get("name"), "a b");
        assert!(f.int("name", 0).is_err());
        assert_eq!(f.int("missing", 7).unwrap(), 7);
    }
}
