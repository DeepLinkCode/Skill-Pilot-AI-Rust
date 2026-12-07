//! Provider-independent chat interface with tool calling, OpenAI-compatible and Anthropic
//! adapters, a cross-provider chain, the failure lab and a scripted provider for tests.

pub mod anthropic;
pub mod chain;
pub mod openai;
pub mod scripted;
pub mod simulate;
pub mod trace;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub use chain::{Chain, Endpoint, Link, ModelInfo, list_models};
pub use scripted::{Scripted, ScriptedStep};
pub use simulate::{FailureMode, simulate};
pub use trace::{Span, Trace, progress, trace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// Assistant messages requesting tools.
    pub tool_calls: Vec<ToolCall>,
    /// Tool result messages.
    pub tool_call_id: String,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: String::new(),
        }
    }
}

/// A model request to execute a tool.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Box<RawValue>,
    /// Opaque per-call metadata some providers require to be echoed back unchanged (Gemini's
    /// thought_signature in extra_content). Never shown, logged or persisted.
    pub provider_data: Option<Box<RawValue>>,
}

impl ToolCall {
    pub fn new(id: &str, name: &str, args: &str) -> Self {
        let arguments =
            RawValue::from_string(args.to_string()).unwrap_or_else(|_| raw_string(args));
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
            provider_data: None,
        }
    }
}

/// `s` as a JSON string value (used when a model sends arguments that are not valid JSON).
pub fn raw_string(s: &str) -> Box<RawValue> {
    RawValue::from_string(serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()))
        .expect("valid JSON string")
}

pub fn raw_json(s: &str) -> Box<RawValue> {
    RawValue::from_string(s.to_string()).unwrap_or_else(|_| raw_string(s))
}

/// A tool declared to the model.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema object.
    pub parameters: Box<RawValue>,
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    /// Ask for a JSON object response when supported.
    pub json: bool,
    pub temperature: f64,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub model: String,
}

/// Classified provider failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Timeout,
    RateLimited,
    Unavailable,
    Auth,
    BadRequest,
    InvalidOutput,
    Disabled,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Timeout => "timeout",
            Kind::RateLimited => "rate_limited",
            Kind::Unavailable => "unavailable",
            Kind::Auth => "auth",
            Kind::BadRequest => "bad_request",
            Kind::InvalidOutput => "invalid_output",
            Kind::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmError {
    pub kind: Kind,
    pub status: u16,
    pub message: String,
    /// Retry-After from a 429, when given.
    pub retry_after: Option<Duration>,
}

impl LlmError {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            status: 0,
            message: message.into(),
            retry_after: None,
        }
    }

    pub fn with_status(kind: Kind, status: u16, message: impl Into<String>) -> Self {
        Self {
            kind,
            status,
            message: message.into(),
            retry_after: None,
        }
    }

    /// Whether retrying may succeed.
    pub fn transient(&self) -> bool {
        matches!(
            self.kind,
            Kind::Timeout | Kind::RateLimited | Kind::Unavailable
        )
    }

    /// Error kind and status only, for traces.
    pub fn label(&self) -> String {
        if self.status != 0 {
            format!("{} (HTTP {})", self.kind.as_str(), self.status)
        } else {
            self.kind.as_str().to_string()
        }
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status != 0 {
            write!(
                f,
                "llm {} (HTTP {}): {}",
                self.kind.as_str(),
                self.status,
                self.message
            )
        } else {
            write!(f, "llm {}: {}", self.kind.as_str(), self.message)
        }
    }
}

impl std::error::Error for LlmError {}

/// Short, safe explanation for end users.
pub fn user_message(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Timeout) => "The AI provider did not respond in time.",
        Some(Kind::RateLimited) => "The AI provider is rate-limiting requests.",
        Some(Kind::Unavailable) => "The AI provider is unavailable.",
        Some(Kind::Auth) => "The AI provider rejected the configured credentials.",
        Some(Kind::BadRequest) => "The AI provider rejected the request.",
        Some(Kind::InvalidOutput) => "The AI provider returned output that failed validation.",
        Some(Kind::Disabled) => "No AI provider is configured.",
        None => "The AI provider failed.",
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    async fn generate(&self, req: Request) -> Result<Response, LlmError>;
    /// Display name for the provider and model (never secrets).
    fn name(&self) -> String;
    /// Whether this is the "no LLM configured" provider.
    fn disabled(&self) -> bool {
        false
    }
}

pub type DynProvider = Arc<dyn Provider>;

/// Used when no LLM is configured; always fails with `Kind::Disabled`.
pub struct Disabled;

#[async_trait]
impl Provider for Disabled {
    async fn generate(&self, _: Request) -> Result<Response, LlmError> {
        Err(LlmError::new(Kind::Disabled, "LLM_PROVIDER is none"))
    }
    fn name(&self) -> String {
        "none".into()
    }
    fn disabled(&self) -> bool {
        true
    }
}

/// Request settings shared by every adapter.
#[derive(Debug, Clone)]
pub struct Tuning {
    pub timeout: Duration,
    pub max_retries: u32,
    pub base_backoff: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            max_retries: 2,
            base_backoff: Duration::from_millis(500),
        }
    }
}

/// Exponential backoff with jitter; a 429 with Retry-After waits that long (≤ 10 s).
pub(crate) fn backoff_delay(base: Duration, attempt: u32, last: &LlmError) -> Duration {
    if last.kind == Kind::RateLimited {
        if let Some(ra) = last.retry_after {
            return ra.min(Duration::from_secs(10));
        }
    }
    let d = base * 2u32.pow(attempt.saturating_sub(1));
    let half = d / 2;
    half + Duration::from_millis(rand::random::<u64>() % (half.as_millis() as u64 + 1))
}

/// Classifies a failed HTTP round trip.
pub(crate) fn transport_error(e: &reqwest::Error, timeout: Duration) -> LlmError {
    if e.is_timeout() {
        LlmError::new(
            Kind::Timeout,
            format!("no response within {}s", timeout.as_secs()),
        )
    } else {
        LlmError::new(Kind::Unavailable, "connection failed")
    }
}

/// Classifies an HTTP error status the same way for every adapter.
pub(crate) fn status_error(status: u16, msg: String, retry_after: Option<&str>) -> LlmError {
    let kind = match status {
        429 => Kind::RateLimited,
        401 | 403 => Kind::Auth,
        408 | 504 => Kind::Timeout,
        s if s >= 500 => Kind::Unavailable,
        _ => Kind::BadRequest,
    };
    let mut e = LlmError::with_status(kind, status, msg);
    if kind == Kind::RateLimited {
        e.retry_after = retry_after
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
    }
    e
}

/// Extracts an error message without echoing large or sensitive bodies.
pub(crate) fn provider_message(raw: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Inner {
        #[serde(default)]
        message: String,
    }
    #[derive(Deserialize)]
    struct Outer {
        #[serde(default)]
        error: Option<Inner>,
        #[serde(default)]
        message: String,
    }
    let mut msg = match serde_json::from_slice::<Outer>(raw) {
        Ok(o) => o
            .error
            .map(|e| e.message)
            .filter(|m| !m.is_empty())
            .unwrap_or(o.message),
        Err(_) => String::new(),
    };
    if msg.is_empty() {
        msg = String::from_utf8_lossy(raw).trim().to_string();
    }
    if msg.chars().count() > 200 {
        msg = msg.chars().take(200).collect::<String>() + "…";
    }
    msg
}

/// Model part of a provider name ("anthropic/claude" → "claude").
pub fn model_of(name: &str) -> &str {
    name.split_once('/').map(|(_, m)| m).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_classification() {
        assert_eq!(
            status_error(429, "x".into(), Some("3")).retry_after,
            Some(Duration::from_secs(3))
        );
        assert_eq!(status_error(401, "".into(), None).kind, Kind::Auth);
        assert_eq!(status_error(503, "".into(), None).kind, Kind::Unavailable);
        assert_eq!(status_error(504, "".into(), None).kind, Kind::Timeout);
        assert_eq!(status_error(400, "".into(), None).kind, Kind::BadRequest);
        assert!(status_error(503, "".into(), None).transient());
        assert!(!status_error(401, "".into(), None).transient());
    }

    #[test]
    fn provider_message_is_bounded() {
        assert_eq!(
            provider_message(br#"{"error":{"message":"bad key"}}"#),
            "bad key"
        );
        assert_eq!(provider_message(br#"{"message":"m"}"#), "m");
        assert!(provider_message("x".repeat(500).as_bytes()).chars().count() <= 201);
    }
}
