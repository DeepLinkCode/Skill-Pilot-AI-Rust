//! The failure lab: providers that fail in a chosen way so the real error path runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;

use super::{DynProvider, Kind, LlmError, Provider, Request, Response, ToolCall};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureMode {
    None,
    Unavailable,
    Timeout,
    RateLimited,
    Auth,
    InvalidOutput,
    MidLoop,
}

impl FailureMode {
    /// Every simulated failure in display order (excluding None).
    pub const ALL: [FailureMode; 6] = [
        FailureMode::Unavailable,
        FailureMode::Timeout,
        FailureMode::RateLimited,
        FailureMode::Auth,
        FailureMode::InvalidOutput,
        FailureMode::MidLoop,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FailureMode::None => "none",
            FailureMode::Unavailable => "unavailable",
            FailureMode::Timeout => "timeout",
            FailureMode::RateLimited => "rate_limited",
            FailureMode::Auth => "auth",
            FailureMode::InvalidOutput => "invalid_output",
            FailureMode::MidLoop => "mid_loop",
        }
    }

    pub fn parse(s: &str) -> Option<FailureMode> {
        if s == "none" {
            return Some(FailureMode::None);
        }
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            FailureMode::Unavailable => "Provider down (HTTP 503)",
            FailureMode::Timeout => "Timeout (no response)",
            FailureMode::RateLimited => "Rate limited (HTTP 429)",
            FailureMode::Auth => "Bad credentials (HTTP 401)",
            FailureMode::InvalidOutput => "Invalid output (empty / unparseable)",
            FailureMode::MidLoop => "Fails mid-loop, after one tool call",
            FailureMode::None => "Off (real provider)",
        }
    }
}

/// How long the timeout mode waits before giving up (milliseconds; shortened by the eval suite).
pub static SIMULATED_TIMEOUT_MS: AtomicU64 = AtomicU64::new(1500);

/// A provider failing in `mode`; each call starts a fresh sequence, so mid-loop counts calls
/// per agent turn. `None` returns `None`.
pub fn simulate(mode: FailureMode) -> Option<DynProvider> {
    (mode != FailureMode::None).then(|| {
        Arc::new(Simulated {
            mode,
            calls: AtomicU32::new(0),
        }) as DynProvider
    })
}

struct Simulated {
    mode: FailureMode,
    calls: AtomicU32,
}

#[async_trait]
impl Provider for Simulated {
    async fn generate(&self, req: Request) -> Result<Response, LlmError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        match self.mode {
            FailureMode::Timeout => {
                tokio::time::sleep(Duration::from_millis(
                    SIMULATED_TIMEOUT_MS.load(Ordering::Relaxed),
                ))
                .await;
                Err(LlmError::new(
                    Kind::Timeout,
                    "simulated: no response before the deadline",
                ))
            }
            FailureMode::RateLimited => Err(LlmError::with_status(
                Kind::RateLimited,
                429,
                "simulated: too many requests",
            )),
            FailureMode::Auth => Err(LlmError::with_status(
                Kind::Auth,
                401,
                "simulated: invalid API key",
            )),
            // A 200 whose body is useless: the caller's own validation must catch it.
            FailureMode::InvalidOutput => Ok(Response {
                content: String::new(),
                model: self.name(),
                tool_calls: vec![],
            }),
            FailureMode::MidLoop if n == 1 && !req.tools.is_empty() => Ok(Response {
                model: self.name(),
                content: String::new(),
                tool_calls: vec![ToolCall::new("sim-1", "get_progress", "{}")],
            }),
            FailureMode::MidLoop => Err(LlmError::with_status(
                Kind::Unavailable,
                503,
                "simulated: provider dropped mid-conversation",
            )),
            _ => Err(LlmError::with_status(
                Kind::Unavailable,
                503,
                "simulated outage",
            )),
        }
    }

    fn name(&self) -> String {
        format!("simulated-{}", self.mode.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolSpec;

    #[tokio::test]
    async fn modes_fail_as_labelled() {
        assert!(simulate(FailureMode::None).is_none());
        for m in FailureMode::ALL {
            assert_eq!(FailureMode::parse(m.as_str()), Some(m));
        }
        let p = simulate(FailureMode::Auth).unwrap();
        assert_eq!(
            p.generate(Request::default()).await.unwrap_err().kind,
            Kind::Auth
        );
        let p = simulate(FailureMode::MidLoop).unwrap();
        let req = Request {
            tools: vec![ToolSpec {
                name: "x".into(),
                description: String::new(),
                parameters: crate::llm::raw_json("{}"),
            }],
            ..Default::default()
        };
        assert_eq!(p.generate(req.clone()).await.unwrap().tool_calls.len(), 1);
        assert_eq!(p.generate(req).await.unwrap_err().kind, Kind::Unavailable);
        assert!(
            simulate(FailureMode::InvalidOutput)
                .unwrap()
                .generate(Request::default())
                .await
                .unwrap()
                .content
                .is_empty()
        );
    }
}
