//! Adapter for OpenAI-compatible `/chat/completions` APIs (OpenAI, Gemini's OpenAI endpoint,
//! OpenRouter, Ollama, LM Studio, vLLM, gateways).

use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::{
    Kind, LlmError, Provider, Request, Response, Role, ToolCall, Tuning, backoff_delay, progress,
    provider_message, raw_json, status_error, trace, transport_error,
};

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    /// Optional for local servers.
    pub api_key: String,
    pub model: String,
    /// Tried in order on the same endpoint only when the model keeps failing transiently.
    pub fallback_models: Vec<String>,
    pub tuning: Tuning,
}

pub struct OpenAi {
    cfg: OpenAiConfig,
    client: reqwest::Client,
}

impl OpenAi {
    pub fn new(mut cfg: OpenAiConfig, client: reqwest::Client) -> Self {
        cfg.base_url = cfg.base_url.trim_end_matches('/').to_string();
        Self { cfg, client }
    }
}

#[derive(Serialize, Deserialize)]
struct WireFunction {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    parameters: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    arguments: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: String,
    #[serde(rename = "type", default = "function_type")]
    kind: String,
    function: WireFunction,
    /// Provider data that must be echoed back (Gemini thought signatures).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    extra_content: Option<Box<RawValue>>,
}

fn function_type() -> String {
    "function".into()
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'a str,
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireToolCall>,
    #[serde(skip_serializing_if = "str::is_empty")]
    tool_call_id: &'a str,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolFn<'a>,
}

#[derive(Serialize)]
struct WireToolFn<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a RawValue,
}

#[derive(Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    temperature: f64,
    #[serde(skip_serializing_if = "is_zero")]
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Deserialize)]
struct WireResponse {
    #[serde(default)]
    model: String,
    #[serde(default)]
    choices: Vec<WireChoice>,
    #[serde(default)]
    error: Option<WireError>,
}

#[derive(Deserialize)]
struct WireChoice {
    message: WireReply,
}

#[derive(Deserialize)]
struct WireReply {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Deserialize)]
struct WireError {
    #[serde(default)]
    message: String,
}

fn to_wire<'a>(model: &'a str, req: &'a Request, json_mode: bool) -> WireRequest<'a> {
    let messages = req
        .messages
        .iter()
        .map(|m| {
            let content =
                if m.role == Role::Assistant && !m.tool_calls.is_empty() && m.content.is_empty() {
                    None
                } else {
                    Some(m.content.as_str())
                };
            WireMessage {
                role: m.role.as_str(),
                content,
                tool_calls: m
                    .tool_calls
                    .iter()
                    .map(|tc| WireToolCall {
                        id: tc.id.clone(),
                        kind: "function".into(),
                        function: WireFunction {
                            name: tc.name.clone(),
                            description: None,
                            parameters: None,
                            arguments: Some(tc.arguments.get().to_string()),
                        },
                        extra_content: tc.provider_data.clone(),
                    })
                    .collect(),
                tool_call_id: &m.tool_call_id,
            }
        })
        .collect();
    WireRequest {
        model,
        messages,
        tools: req
            .tools
            .iter()
            .map(|t| WireTool {
                kind: "function",
                function: WireToolFn {
                    name: &t.name,
                    description: &t.description,
                    parameters: &t.parameters,
                },
            })
            .collect(),
        temperature: req.temperature,
        max_tokens: req.max_tokens,
        response_format: json_mode.then_some(ResponseFormat {
            kind: "json_object",
        }),
    }
}

impl OpenAi {
    async fn once(
        &self,
        model: &str,
        req: &Request,
        json_mode: bool,
    ) -> Result<Response, LlmError> {
        let body = serde_json::to_vec(&to_wire(model, req, json_mode))
            .map_err(|e| LlmError::new(Kind::BadRequest, format!("encode request: {e}")))?;
        let mut rb = self
            .client
            .post(format!("{}/chat/completions", self.cfg.base_url))
            .timeout(self.cfg.tuning.timeout)
            .header("Content-Type", "application/json")
            .body(body);
        if !self.cfg.api_key.is_empty() {
            rb = rb.bearer_auth(&self.cfg.api_key);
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
        if raw.len() > 2 << 20 {
            return Err(LlmError::new(Kind::InvalidOutput, "response too large"));
        }
        if status >= 400 {
            return Err(status_error(
                status,
                provider_message(&raw),
                retry_after.as_deref(),
            ));
        }
        let wire: WireResponse = serde_json::from_slice(&raw)
            .map_err(|_| LlmError::new(Kind::InvalidOutput, "response is not valid JSON"))?;
        if let Some(e) = wire.error {
            return Err(LlmError::new(Kind::Unavailable, e.message));
        }
        let Some(choice) = wire.choices.into_iter().next() else {
            return Err(LlmError::new(
                Kind::InvalidOutput,
                "response has no choices",
            ));
        };
        let mut out = Response {
            model: wire.model,
            content: choice.message.content.unwrap_or_default(),
            tool_calls: vec![],
        };
        for tc in choice.message.tool_calls {
            let args = tc.function.arguments.unwrap_or_default();
            let args = if args.trim().is_empty() {
                "{}".to_string()
            } else {
                args
            };
            out.tool_calls.push(ToolCall {
                id: tc.id,
                name: tc.function.name,
                arguments: raw_json(&args),
                provider_data: tc.extra_content,
            });
        }
        if out.content.is_empty() && out.tool_calls.is_empty() {
            return Err(LlmError::new(Kind::InvalidOutput, "empty response"));
        }
        Ok(out)
    }

    /// One model, retrying transient failures with backoff. Fallback models get one retry so a
    /// full outage still ends within the agent budget.
    async fn generate_model(&self, model: &str, req: &Request) -> Result<Response, LlmError> {
        let retries = if model == self.cfg.model {
            self.cfg.tuning.max_retries
        } else {
            self.cfg.tuning.max_retries.min(1)
        };
        let mut json_mode = req.json;
        let mut attempt = 0u32;
        let mut last: Option<LlmError> = None;
        while attempt <= retries {
            if let Some(l) = &last {
                let d = backoff_delay(self.cfg.tuning.base_backoff, attempt, l);
                progress(format!(
                    "{model} returned {}; retrying in {:.1}s…",
                    l.kind.as_str(),
                    d.as_secs_f64()
                ));
                tokio::time::sleep(d).await;
            }
            let started = Instant::now();
            let r = self.once(model, req, json_mode).await;
            if let Some(t) = trace() {
                t.add(
                    "attempt",
                    model,
                    started,
                    r.as_ref().err().map(LlmError::label),
                    &format!("attempt {}", attempt + 1),
                );
            }
            match r {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    // Some compatible servers reject response_format; retry once without it.
                    if e.kind == Kind::BadRequest
                        && json_mode
                        && e.message.to_lowercase().contains("response_format")
                    {
                        json_mode = false;
                        continue;
                    }
                    if !e.transient() {
                        return Err(e);
                    }
                    last = Some(e);
                }
            }
            attempt += 1;
        }
        Err(last.unwrap_or_else(|| LlmError::new(Kind::Unavailable, "no attempt made")))
    }
}

#[async_trait]
impl Provider for OpenAi {
    /// Primary model, then each fallback model in turn; only transient failures move on.
    async fn generate(&self, req: Request) -> Result<Response, LlmError> {
        let mut models = vec![self.cfg.model.clone()];
        models.extend(self.cfg.fallback_models.iter().cloned());
        let n = models.len();
        let mut last = None;
        for (i, model) in models.iter().enumerate() {
            match self.generate_model(model, &req).await {
                Ok(mut r) => {
                    if r.model.is_empty() {
                        r.model = model.clone();
                    }
                    return Ok(r);
                }
                Err(e) if e.transient() && i + 1 < n => {
                    progress(format!(
                        "{model} is {}; trying fallback model {}…",
                        e.kind.as_str(),
                        models[i + 1]
                    ));
                    last = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| LlmError::new(Kind::Unavailable, "no model")))
    }

    fn name(&self) -> String {
        format!("openai-compatible/{}", self.cfg.model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Message, ToolSpec};

    #[test]
    fn wire_format_echoes_provider_data_and_omits_empty_assistant_content() {
        let mut asst = Message::new(Role::Assistant, "");
        let mut tc = ToolCall::new("c1", "get_progress", "{}");
        tc.provider_data = Some(raw_json(r#"{"google":{"thought_signature":"sig"}}"#));
        asst.tool_calls.push(tc);
        let req = Request {
            messages: vec![Message::new(Role::User, "hi"), asst],
            tools: vec![ToolSpec {
                name: "t".into(),
                description: "d".into(),
                parameters: raw_json(r#"{"type":"object"}"#),
            }],
            json: true,
            ..Default::default()
        };
        let v: serde_json::Value = serde_json::to_value(to_wire("m", &req, true)).unwrap();
        assert_eq!(v["messages"][1]["content"], serde_json::Value::Null);
        assert_eq!(
            v["messages"][1]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "sig"
        );
        assert_eq!(v["response_format"]["type"], "json_object");
        assert_eq!(v["tools"][0]["type"], "function");
    }
}
