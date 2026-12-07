//! Deterministic provider for tests and the eval suite: returns its steps in order.

use std::sync::Mutex;

use async_trait::async_trait;

use super::{Kind, LlmError, Provider, Request, Response, ToolCall};

type Check = Box<dyn Fn(&Request) -> Result<(), String> + Send + Sync>;

pub struct ScriptedStep {
    pub result: Result<Response, LlmError>,
    /// Inspects the request that produced this step.
    pub check: Option<Check>,
}

impl ScriptedStep {
    pub fn answer(content: &str) -> Self {
        Self {
            result: Ok(Response {
                content: content.into(),
                ..Default::default()
            }),
            check: None,
        }
    }
    pub fn tools(calls: Vec<ToolCall>) -> Self {
        Self {
            result: Ok(Response {
                tool_calls: calls,
                ..Default::default()
            }),
            check: None,
        }
    }
    pub fn err(e: LlmError) -> Self {
        Self {
            result: Err(e),
            check: None,
        }
    }
    pub fn checked(
        mut self,
        f: impl Fn(&Request) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.check = Some(Box::new(f));
        self
    }
}

pub struct Scripted {
    steps: Mutex<std::collections::VecDeque<ScriptedStep>>,
    requests: Mutex<Vec<Request>>,
}

impl Scripted {
    pub fn new(steps: Vec<ScriptedStep>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Number of requests received.
    pub fn requests(&self) -> usize {
        self.requests.lock().expect("lock").len()
    }

    pub fn last_request(&self) -> Option<Request> {
        self.requests.lock().expect("lock").last().cloned()
    }
}

#[async_trait]
impl Provider for Scripted {
    async fn generate(&self, req: Request) -> Result<Response, LlmError> {
        let step = self.steps.lock().expect("lock").pop_front();
        self.requests.lock().expect("lock").push(req.clone());
        let Some(st) = step else {
            return Err(LlmError::new(
                Kind::InvalidOutput,
                "scripted provider exhausted",
            ));
        };
        if let Some(c) = &st.check {
            c(&req)
                .map_err(|e| LlmError::new(Kind::InvalidOutput, format!("scripted check: {e}")))?;
        }
        st.result
    }

    fn name(&self) -> String {
        "scripted-test".into()
    }
}
