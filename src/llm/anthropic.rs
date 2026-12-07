//! Adapter for the native Anthropic Messages API with tool use.

use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::{
    Kind, LlmError, Provider, Request, Response, Role, ToolCall, Tuning, backoff_delay, progress,
    provider_message, raw_json, status_error, trace, transport_error,
};

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub tuning: Tuning,
}

pub struct Anthropic {
    cfg: AnthropicConfig,
    client: reqwest::Client,
}

impl Anthropic {
    pub fn new(mut cfg: AnthropicConfig, client: reqwest::Client) -> Self {
        if cfg.base_url.is_empty() {
            cfg.base_url = "https://api.anthropic.com/v1".into();
        }
        cfg.base_url = cfg.base_url.trim_end_matches('/').to_string();
        Self { cfg, client }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Block {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    input: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    tool_use_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    content: Option<String>,
}

impl Block {
    fn text(t: &str) -> Self {
        Block {
            kind: "text".into(),
            text: Some(t.into()),
            id: None,
            name: None,
            input: None,
            tool_use_id: None,
            content: None,
        }
    }
}

#[derive(Serialize)]
struct WireMessage {
    role: &'static str,
    content: Vec<Block>,
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a RawValue,
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "String::is_empty")]
    system: String,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
}

#[derive(Deserialize)]
struct WireResponse {
    #[serde(default)]
    model: String,
    #[serde(default)]
    content: Vec<Block>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    error: Option<WireError>,
}

#[derive(Deserialize)]
struct WireError {
    #[serde(default)]
    message: String,
}

/// System messages go to the top-level `system` field; consecutive same-role blocks merge into
/// one turn, since the API requires alternating roles.
fn to_wire<'a>(model: &'a str, req: &'a Request) -> WireRequest<'a> {
    let mut system: Vec<String> = Vec::new();
    let mut messages: Vec<WireMessage> = Vec::new();
    let mut add = |role: &'static str, b: Block| match messages.last_mut() {
        Some(m) if m.role == role => m.content.push(b),
        _ => messages.push(WireMessage {
            role,
            content: vec![b],
        }),
    };
    for m in &req.messages {
        match m.role {
            Role::System => system.push(m.content.clone()),
            Role::User => add("user", Block::text(&m.content)),
            Role::Assistant => {
                if !m.content.trim().is_empty() {
                    add("assistant", Block::text(&m.content));
                }
                for tc in &m.tool_calls {
                    let is_object = matches!(
                        serde_json::from_str::<serde_json::Value>(tc.arguments.get()),
                        Ok(serde_json::Value::Object(_))
                    );
                    let input = if is_object {
                        tc.arguments.clone()
                    } else {
                        raw_json("{}")
                    };
                    add(
                        "assistant",
                        Block {
                            kind: "tool_use".into(),
                            text: None,
                            id: Some(tc.id.clone()),
                            name: Some(tc.name.clone()),
                            input: Some(input),
                            tool_use_id: None,
                            content: None,
                        },
                    );
                }
            }
            Role::Tool => add(
                "user",
                Block {
                    kind: "tool_result".into(),
                    text: None,
                    id: None,
                    name: None,
                    input: None,
                    tool_use_id: Some(m.tool_call_id.clone()),
                    content: Some(m.content.clone()),
                },
            ),
        }
    }
    if req.json {
        system.push("Reply with a single JSON object only, no prose and no code fences.".into());
    }
    WireRequest {
        model,
        system: system.join("\n\n"),
        messages,
        tools: req
            .tools
            .iter()
            .map(|t| WireTool {
                name: &t.name,
                description: &t.description,
                input_schema: &t.parameters,
            })
            .collect(),
        max_tokens: if req.max_tokens == 0 {
            1024
        } else {
            req.max_tokens
        },
        temperature: (req.temperature > 0.0).then_some(req.temperature),
    }
}

impl Anthropic {
    async fn once(&self, req: &Request) -> Result<Response, LlmError> {
        let body = serde_json::to_vec(&to_wire(&self.cfg.model, req))
            .map_err(|e| LlmError::new(Kind::BadRequest, format!("encode request: {e}")))?;
        let mut rb = self
            .client
            .post(format!("{}/messages", self.cfg.base_url))
            .timeout(self.cfg.tuning.timeout)
            .header("Content-Type", "application/json")
            .header("anthropic-version", ANTHROPIC_VERSION)
            .body(body);
        if !self.cfg.api_key.is_empty() {
            rb = rb.header("x-api-key", &self.cfg.api_key);
        }
        let res = rb
            .send()
            .await
            .map_err(|e| transport_error(&e, self.cfg.tuning.timeout))?;
        let status = res.status().as_u16();
        let retry_after = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let raw = res
            .bytes()
            .await
            .map_err(|e| transport_error(&e, self.cfg.tuning.timeout))?;
        if status >= 400 {
            let mut e = status_error(status, provider_message(&raw), retry_after.as_deref());
            if status == 529 {
                e.kind = Kind::Unavailable; // Anthropic "overloaded"
            }
            return Err(e);
        }
        let wire: WireResponse = serde_json::from_slice(&raw)
            .map_err(|_| LlmError::new(Kind::InvalidOutput, "response is not valid JSON"))?;
        if let Some(e) = wire.error {
            return Err(LlmError::new(Kind::Unavailable, e.message));
        }
        let mut out = Response {
            model: wire.model,
            ..Default::default()
        };
        for b in wire.content {
            match b.kind.as_str() {
                "text" => out.content.push_str(b.text.as_deref().unwrap_or("")),
                "tool_use" => out.tool_calls.push(ToolCall {
                    id: b.id.unwrap_or_default(),
                    name: b.name.unwrap_or_default(),
                    arguments: b.input.unwrap_or_else(|| raw_json("{}")),
                    provider_data: None,
                }),
                _ => {}
            }
        }
        if out.content.trim().is_empty() && out.tool_calls.is_empty() {
            return Err(LlmError::new(
                Kind::InvalidOutput,
                format!(
                    "empty response (stop_reason {})",
                    wire.stop_reason.unwrap_or_default()
                ),
            ));
        }
        Ok(out)
    }
}

#[async_trait]
impl Provider for Anthropic {
    async fn generate(&self, req: Request) -> Result<Response, LlmError> {
        let mut last: Option<LlmError> = None;
        for attempt in 0..=self.cfg.tuning.max_retries {
            if let Some(l) = &last {
                let d = backoff_delay(self.cfg.tuning.base_backoff, attempt, l);
                progress(format!(
                    "{} returned {}; retrying in {:.1}s…",
                    self.cfg.model,
                    l.kind.as_str(),
                    d.as_secs_f64()
                ));
                tokio::time::sleep(d).await;
            }
            let started = Instant::now();
            let r = self.once(&req).await;
            if let Some(t) = trace() {
                t.add(
                    "attempt",
                    &self.cfg.model,
                    started,
                    r.as_ref().err().map(LlmError::label),
                    &format!("attempt {}", attempt + 1),
                );
            }
            match r {
                Ok(resp) => return Ok(resp),
                Err(e) if e.transient() => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| LlmError::new(Kind::Unavailable, "no attempt made")))
    }

    fn name(&self) -> String {
        format!("anthropic/{}", self.cfg.model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;

    #[test]
    fn merges_tool_results_and_lifts_system() {
        let mut asst = Message::new(Role::Assistant, "");
        asst.tool_calls = vec![
            ToolCall::new("a", "x", "{}"),
            ToolCall::new("b", "y", "not json"),
        ];
        let mut t1 = Message::new(Role::Tool, "r1");
        t1.tool_call_id = "a".into();
        let mut t2 = Message::new(Role::Tool, "r2");
        t2.tool_call_id = "b".into();
        let req = Request {
            messages: vec![
                Message::new(Role::System, "sys"),
                Message::new(Role::User, "hi"),
                asst,
                t1,
                t2,
            ],
            json: true,
            ..Default::default()
        };
        let v = serde_json::to_value(to_wire("m", &req)).unwrap();
        assert!(v["system"].as_str().unwrap().starts_with("sys"));
        assert_eq!(v["messages"].as_array().unwrap().len(), 3);
        assert_eq!(
            v["messages"][1]["content"][1]["input"],
            serde_json::json!({})
        );
        assert_eq!(v["messages"][2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(v["max_tokens"], 1024);
    }
}
