//! Model listing and the cross-provider fallback chain.

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::anthropic::ANTHROPIC_VERSION;
use super::{
    DynProvider, Kind, LlmError, Provider, Request, Response, model_of, progress, provider_message,
    status_error, transport_error,
};

pub const API_OPENAI: &str = "openai";
pub const API_ANTHROPIC: &str = "anthropic";

/// One configured endpoint, credentials included. Never log it.
#[derive(Clone)]
pub struct Endpoint {
    pub api: String,
    pub base_url: String,
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Known to support tool calling (or unknown: true).
    pub tools: bool,
}

/// Asks the endpoint for its models (GET {base}/models) in the OpenAI or Anthropic shape.
/// IDs are de-duplicated and sorted; Gemini's "models/" prefix is removed.
pub async fn list_models(
    client: &reqwest::Client,
    ep: &Endpoint,
) -> Result<Vec<ModelInfo>, LlmError> {
    let mut url = format!("{}/models", ep.base_url.trim_end_matches('/'));
    if ep.api == API_ANTHROPIC {
        url.push_str("?limit=1000"); // Anthropic pages at 20; other APIs reject unknown parameters
    }
    let mut rb = client.get(url).timeout(Duration::from_secs(20));
    if ep.api == API_ANTHROPIC {
        rb = rb.header("anthropic-version", ANTHROPIC_VERSION);
        if !ep.api_key.is_empty() {
            rb = rb.header("x-api-key", &ep.api_key);
        }
    } else if !ep.api_key.is_empty() {
        rb = rb.bearer_auth(&ep.api_key);
    }
    let res = rb
        .send()
        .await
        .map_err(|e| transport_error(&e, Duration::from_secs(20)))?;
    let status = res.status().as_u16();
    let raw = res
        .bytes()
        .await
        .map_err(|e| transport_error(&e, Duration::from_secs(20)))?;
    if status >= 400 {
        return Err(status_error(status, provider_message(&raw), None));
    }
    parse_models(&raw)
}

fn parse_models(raw: &[u8]) -> Result<Vec<ModelInfo>, LlmError> {
    #[derive(Deserialize)]
    struct Caps {
        tool_calling: Option<bool>,
    }
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        display_name: String,
        #[serde(default)]
        capabilities: Option<Caps>,
    }
    #[derive(Deserialize)]
    struct Wire {
        #[serde(default)]
        data: Vec<Item>,
    }
    let w: Wire = serde_json::from_slice(raw)
        .map_err(|_| LlmError::new(Kind::InvalidOutput, "model list is not valid JSON"))?;
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<ModelInfo> = w
        .data
        .into_iter()
        .filter_map(|m| {
            let id = m.id.trim().trim_start_matches("models/").to_string();
            if id.is_empty() || !seen.insert(id.clone()) {
                return None;
            }
            let tools = m.capabilities.and_then(|c| c.tool_calling).unwrap_or(true);
            Some(ModelInfo {
                id,
                name: if m.display_name.is_empty() {
                    m.name
                } else {
                    m.display_name
                },
                tools,
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// One model on one endpoint, a member of a fallback chain.
#[derive(Clone)]
pub struct Link {
    /// Provider name shown in traces, e.g. "Omniroute".
    pub label: String,
    pub provider: DynProvider,
}

/// Tries each link in order, moving on only for transient failures or a rejected key. Bad
/// requests and invalid output stop the chain: they would fail the same way elsewhere.
pub struct Chain {
    pub links: Vec<Link>,
}

fn kind_phrase(k: Kind) -> &'static str {
    match k {
        Kind::Auth => "key or model rejected",
        Kind::RateLimited => "rate limited",
        Kind::Timeout => "timed out",
        _ => "unavailable",
    }
}

#[async_trait]
impl Provider for Chain {
    async fn generate(&self, req: Request) -> Result<Response, LlmError> {
        if self.links.is_empty() {
            return Err(LlmError::new(Kind::Disabled, "no provider configured"));
        }
        let n = self.links.len();
        let mut last = None;
        for (i, l) in self.links.iter().enumerate() {
            match l.provider.generate(req.clone()).await {
                Ok(mut r) => {
                    if r.model.is_empty() {
                        r.model = l.provider.name();
                    }
                    return Ok(r);
                }
                Err(e) if i + 1 < n && (e.transient() || e.kind == Kind::Auth) => {
                    let next = &self.links[i + 1];
                    progress(format!(
                        "{} on {} failed ({}); falling back to {} on {}…",
                        model_of(&l.provider.name()),
                        l.label,
                        kind_phrase(e.kind),
                        model_of(&next.provider.name()),
                        next.label
                    ));
                    last = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| LlmError::new(Kind::Unavailable, "chain exhausted")))
    }

    fn name(&self) -> String {
        self.links
            .first()
            .map(|l| l.provider.name())
            .unwrap_or_else(|| "none".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Scripted, ScriptedStep};
    use std::sync::Arc;

    #[test]
    fn parses_openai_and_gemini_model_lists() {
        let m = parse_models(br#"{"data":[{"id":"models/gemini-x"},{"id":"b","display_name":"B","capabilities":{"tool_calling":false}},{"id":"models/gemini-x"}]}"#).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "b");
        assert!(!m[0].tools);
        assert_eq!(m[1].id, "gemini-x");
    }

    #[tokio::test]
    async fn chain_falls_back_on_auth_and_stops_on_bad_request() {
        let down = Arc::new(Scripted::new(vec![ScriptedStep::err(
            LlmError::with_status(Kind::Auth, 401, "bad key"),
        )]));
        let ok = Arc::new(Scripted::new(vec![ScriptedStep::answer("hi")]));
        let c = Chain {
            links: vec![
                Link {
                    label: "A".into(),
                    provider: down,
                },
                Link {
                    label: "B".into(),
                    provider: ok,
                },
            ],
        };
        assert_eq!(c.generate(Request::default()).await.unwrap().content, "hi");

        let bad = Arc::new(Scripted::new(vec![ScriptedStep::err(
            LlmError::with_status(Kind::BadRequest, 400, "no"),
        )]));
        let never = Arc::new(Scripted::new(vec![ScriptedStep::answer("unused")]));
        let c = Chain {
            links: vec![
                Link {
                    label: "A".into(),
                    provider: bad,
                },
                Link {
                    label: "B".into(),
                    provider: never.clone(),
                },
            ],
        };
        assert_eq!(
            c.generate(Request::default()).await.unwrap_err().kind,
            Kind::BadRequest
        );
        assert_eq!(never.requests(), 0);
    }
}
