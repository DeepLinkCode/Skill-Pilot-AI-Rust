//! Per-turn traces and progress reporting, carried through async calls with task-locals
//! (the Rust counterpart of Go's context values). Only safe metadata is recorded.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// One timed step of an agent turn: an LLM call, a provider attempt, a tool or the fallback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// llm | attempt | tool | fallback
    pub kind: String,
    pub name: String,
    /// Offset from the start of the turn.
    pub start_ms: i64,
    pub duration_ms: i64,
    pub ok: bool,
    /// Error kind and HTTP status only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug)]
pub struct Trace {
    start: Instant,
    spans: Mutex<Vec<Span>>,
}

impl Default for Trace {
    fn default() -> Self {
        Self::new()
    }
}

impl Trace {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            spans: Mutex::new(Vec::new()),
        }
    }

    /// Reserves a span now (so a parent precedes the spans recorded while it runs) and returns
    /// its index for `finish`.
    pub fn begin(&self, kind: &str, name: &str, start: Instant) -> usize {
        let mut s = self.spans.lock().expect("trace lock");
        s.push(Span {
            kind: kind.into(),
            name: name.into(),
            start_ms: start.saturating_duration_since(self.start).as_millis() as i64,
            duration_ms: 0,
            ok: true,
            error: String::new(),
            detail: String::new(),
        });
        s.len() - 1
    }

    pub fn finish(&self, i: usize, start: Instant, error: Option<String>, detail: &str) {
        let mut s = self.spans.lock().expect("trace lock");
        if let Some(sp) = s.get_mut(i) {
            sp.duration_ms = start.elapsed().as_millis() as i64;
            sp.ok = error.is_none();
            sp.error = error.unwrap_or_default();
            sp.detail = detail.into();
        }
    }

    pub fn add(&self, kind: &str, name: &str, start: Instant, error: Option<String>, detail: &str) {
        let i = self.begin(kind, name, start);
        self.finish(i, start, error, detail);
    }

    pub fn spans(&self) -> Vec<Span> {
        self.spans.lock().expect("trace lock").clone()
    }
}

pub type ProgressFn = Arc<dyn Fn(String) + Send + Sync>;

tokio::task_local! {
    static TRACE: Arc<Trace>;
    static PROGRESS: ProgressFn;
}

/// Runs `f` with `t` as the current trace.
pub async fn with_trace<F: Future>(t: Arc<Trace>, f: F) -> F::Output {
    TRACE.scope(t, f).await
}

/// Runs `f` reporting progress lines to `p`.
pub async fn with_progress<F: Future>(p: ProgressFn, f: F) -> F::Output {
    PROGRESS.scope(p, f).await
}

/// The current trace, if any.
pub fn trace() -> Option<Arc<Trace>> {
    TRACE.try_with(|t| t.clone()).ok()
}

/// Reports a short, user-facing progress line (no prompts, keys or raw output).
pub fn progress(msg: impl Into<String>) {
    let msg = msg.into();
    let _ = PROGRESS.try_with(|p| p(msg));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spans_and_progress_flow_through_scopes() {
        let t = Arc::new(Trace::new());
        let lines = Arc::new(Mutex::new(Vec::new()));
        let l2 = lines.clone();
        with_progress(
            Arc::new(move |m| l2.lock().unwrap().push(m)),
            with_trace(t.clone(), async {
                let start = Instant::now();
                let i = trace().unwrap().begin("llm", "m", start);
                trace()
                    .unwrap()
                    .add("attempt", "m", start, Some("timeout".into()), "attempt 1");
                trace().unwrap().finish(i, start, None, "final answer");
                progress("hello");
            }),
        )
        .await;
        let s = t.spans();
        assert_eq!((s[0].kind.as_str(), s[0].ok, s[1].ok), ("llm", true, false));
        assert_eq!(lines.lock().unwrap().as_slice(), ["hello"]);
        progress("ignored outside a scope");
        assert!(trace().is_none());
    }
}
