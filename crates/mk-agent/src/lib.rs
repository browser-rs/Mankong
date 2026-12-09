//! Minimal browser agent loop.
//!
//! The loop is model-agnostic: `ScriptedModel` is a deterministic planner for
//! tests/smoke, `OpenAiModel` talks to any OpenAI-compatible chat endpoint.

use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use mk_tools::{ToolCall as ToolInvocation, ToolContext, ToolResult, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("model error: {0}")]
    Model(String),
    #[error("max steps reached")]
    MaxSteps,
    #[error("missing configuration: {0}")]
    Config(String),
    #[error("cancelled")]
    Cancelled,
}

/// Shared cooperative cancellation flag for one agent run.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ModelStep {
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub role: String,
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn assistant(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content,
            tool_calls,
            tool_call_id: None,
        }
    }

    pub fn tool(tool_call_id: String, content: String) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(content),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id),
        }
    }
}

#[async_trait]
pub trait Model: Send + Sync {
    async fn next(
        &mut self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<ModelStep, AgentError>;
}

#[derive(Debug, Clone)]
pub struct AgentStep {
    pub tool: String,
    pub arguments: Value,
    pub result: ToolResult,
}

#[derive(Debug, Clone)]
pub struct AgentOutcome {
    pub summary: String,
    pub steps: Vec<AgentStep>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEvent {
    Assistant {
        text: String,
    },
    ToolCall {
        tool: String,
        arguments: Value,
    },
    ToolResult {
        tool: String,
        ok: bool,
        data: Value,
        error: Option<String>,
    },
    Finished {
        summary: String,
    },
    Cancelled,
    Error {
        message: String,
    },
}

pub struct Agent {
    model: Box<dyn Model>,
    context: ToolContext,
    max_steps: usize,
    events: Option<mpsc::UnboundedSender<AgentEvent>>,
    cancel: CancelToken,
}

impl Agent {
    pub fn new(model: Box<dyn Model>, context: ToolContext, max_steps: usize) -> Self {
        Self {
            model,
            context,
            max_steps,
            events: None,
            cancel: CancelToken::new(),
        }
    }

    pub fn with_events(
        model: Box<dyn Model>,
        context: ToolContext,
        max_steps: usize,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        Self {
            model,
            context,
            max_steps,
            events: Some(events),
            cancel: CancelToken::new(),
        }
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    fn cancelled(&mut self) -> Result<AgentOutcome, AgentError> {
        self.emit(AgentEvent::Cancelled);
        Err(AgentError::Cancelled)
    }

    fn emit(&self, event: AgentEvent) {
        if let Some(events) = self.events.as_ref() {
            let _ = events.send(event);
        }
    }

    pub async fn run(&mut self, task: &str) -> Result<AgentOutcome, AgentError> {
        let tools = mk_tools::specs();
        let mut messages = vec![
            Message::system(SYSTEM_PROMPT),
            Message::user(task.to_string()),
        ];
        let mut steps = Vec::new();

        for _ in 0..self.max_steps {
            if self.cancel.is_cancelled() {
                return self.cancelled();
            }

            let step = self.model.next(&messages, &tools).await?;

            if self.cancel.is_cancelled() {
                return self.cancelled();
            }

            if let Some(content) = step.content.as_ref() {
                tracing::info!(%content, "agent");
                self.emit(AgentEvent::Assistant {
                    text: content.clone(),
                });
            }

            if step.tool_calls.is_empty() {
                let summary = step
                    .content
                    .unwrap_or_else(|| "model returned no tool call".to_string());
                self.emit(AgentEvent::Finished {
                    summary: summary.clone(),
                });
                return Ok(AgentOutcome { summary, steps });
            }

            messages.push(Message::assistant(
                step.content.clone(),
                step.tool_calls.clone(),
            ));

            for call in step.tool_calls {
                if self.cancel.is_cancelled() {
                    return self.cancelled();
                }

                if call.name == "finish" {
                    let summary = call
                        .arguments
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("done")
                        .to_string();
                    self.emit(AgentEvent::Finished {
                        summary: summary.clone(),
                    });
                    return Ok(AgentOutcome { summary, steps });
                }

                tracing::info!(
                    tool = %call.name,
                    arguments = ?call.arguments,
                    "agent tool call"
                );
                self.emit(AgentEvent::ToolCall {
                    tool: call.name.clone(),
                    arguments: call.arguments.clone(),
                });

                let result = mk_tools::execute(
                    &self.context,
                    &ToolInvocation {
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    },
                )
                .await;

                self.emit(AgentEvent::ToolResult {
                    tool: call.name.clone(),
                    ok: result.is_ok(),
                    data: result.data.clone(),
                    error: result.error.clone(),
                });

                let content =
                    serde_json::to_string(&result).unwrap_or_else(|_| "{\"ok\":false}".to_string());
                messages.push(Message::tool(call.id.clone(), content));

                if !result.is_ok() {
                    tracing::warn!(
                        tool = %call.name,
                        error = ?result.error,
                        "agent tool failed"
                    );
                }

                steps.push(AgentStep {
                    tool: call.name,
                    arguments: call.arguments,
                    result,
                });

                if self.cancel.is_cancelled() {
                    return self.cancelled();
                }
            }
        }

        self.emit(AgentEvent::Error {
            message: "max steps reached".to_string(),
        });
        Err(AgentError::MaxSteps)
    }
}

const SYSTEM_PROMPT: &str = r#"You are Mankong, a browser agent.
You see the page through `observe` and act with click, type_text, fill, select, hover, scroll, press_key, navigate and wait.
Rules:
- Only use element refs returned by the latest `observe`.
- After navigation or a `stale_ref` result, call `observe` again.
- Prefer one small action at a time and verify the result.
- Never invent credentials or payment details.
- When the task is complete, call `finish` with a concise summary.
"#;

/// Deterministic planner used by the smoke test: observe -> click first link -> finish.
#[derive(Default)]
pub struct ScriptedModel {
    step: usize,
}

#[async_trait]
impl Model for ScriptedModel {
    async fn next(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
    ) -> Result<ModelStep, AgentError> {
        let step = self.step;
        self.step += 1;

        match step {
            0 => Ok(ModelStep {
                content: Some("Observe the page first.".to_string()),
                tool_calls: vec![ToolCall {
                    id: "1".to_string(),
                    name: "observe".to_string(),
                    arguments: json!({}),
                }],
            }),
            1 => {
                let observation = last_tool_data(messages);
                let link = observation
                    .get("elements")
                    .and_then(Value::as_array)
                    .and_then(|elements| {
                        elements
                            .iter()
                            .find(|element| element.get("tag").and_then(Value::as_str) == Some("a"))
                    })
                    .and_then(|element| element.get("ref").and_then(Value::as_str));

                match link {
                    Some(reference) => Ok(ModelStep {
                        content: Some(format!("Click the first link ({reference}).")),
                        tool_calls: vec![ToolCall {
                            id: "2".to_string(),
                            name: "click".to_string(),
                            arguments: json!({ "ref": reference }),
                        }],
                    }),
                    None => Ok(ModelStep {
                        content: Some("No link found.".to_string()),
                        tool_calls: vec![ToolCall {
                            id: "2".to_string(),
                            name: "finish".to_string(),
                            arguments: json!({ "summary": "No link found on the page." }),
                        }],
                    }),
                }
            }
            2 => {
                let result = last_tool_data(messages);
                let summary = format!("Clicked the first link: {result}");
                Ok(ModelStep {
                    content: Some(summary.clone()),
                    tool_calls: vec![ToolCall {
                        id: "3".to_string(),
                        name: "finish".to_string(),
                        arguments: json!({ "summary": summary }),
                    }],
                })
            }
            _ => Ok(ModelStep {
                content: Some("done".to_string()),
                tool_calls: Vec::new(),
            }),
        }
    }
}

fn last_tool_data(messages: &[Message]) -> Value {
    messages
        .iter()
        .rev()
        .find(|message| message.role == "tool")
        .and_then(|message| message.content.as_deref())
        .and_then(|content| serde_json::from_str::<Value>(content).ok())
        .and_then(|result| result.get("data").cloned())
        .unwrap_or(Value::Null)
}

/// OpenAI-compatible chat-completions model (OpenAI, DeepSeek, GLM, etc.).
pub struct OpenAiModel {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
}

impl OpenAiModel {
    pub fn from_env() -> Result<Self, AgentError> {
        let api_key = env::var("OPENAI_API_KEY")
            .map_err(|_| AgentError::Config("OPENAI_API_KEY is not set".to_string()))?;
        let base_url =
            env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
        let model = env::var("OPENAI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string());

        Ok(Self {
            client: reqwest::Client::new(),
            api_key,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
        })
    }

    fn to_openai_messages(messages: &[Message]) -> Vec<Value> {
        messages
            .iter()
            .map(|message| {
                let mut value = json!({
                    "role": message.role,
                });
                if let Some(content) = message.content.as_ref() {
                    value["content"] = json!(content);
                }
                if let Some(tool_call_id) = message.tool_call_id.as_ref() {
                    value["tool_call_id"] = json!(tool_call_id);
                }
                if !message.tool_calls.is_empty() {
                    value["tool_calls"] = json!(message
                        .tool_calls
                        .iter()
                        .map(|call| json!({
                            "id": call.id,
                            "type": "function",
                            "function": {
                                "name": call.name,
                                "arguments": serde_json::to_string(&call.arguments)
                                    .unwrap_or_else(|_| "{}".to_string())
                            }
                        }))
                        .collect::<Vec<_>>());
                }
                value
            })
            .collect()
    }

    fn to_openai_tools(tools: &[ToolSpec]) -> Vec<Value> {
        tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect()
    }
}

#[async_trait]
impl Model for OpenAiModel {
    async fn next(
        &mut self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<ModelStep, AgentError> {
        let body = json!({
            "model": self.model,
            "messages": Self::to_openai_messages(messages),
            "tools": Self::to_openai_tools(tools),
            "tool_choice": "auto",
        });

        let response = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| AgentError::Model(error.to_string()))?;

        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| AgentError::Model(error.to_string()))?;

        if !status.is_success() {
            return Err(AgentError::Model(format!("HTTP {status}: {text}")));
        }

        let value: Value = serde_json::from_str(&text)
            .map_err(|error| AgentError::Model(format!("decode response: {error}")))?;

        let message = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .ok_or_else(|| AgentError::Model("missing choices[0].message".to_string()))?;

        let content = message
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_string);

        let tool_calls = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|call| {
                        let id = call.get("id")?.as_str()?.to_string();
                        let function = call.get("function")?;
                        let name = function.get("name")?.as_str()?.to_string();
                        let arguments = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                            .unwrap_or(Value::Null);
                        Some(ToolCall {
                            id,
                            name,
                            arguments,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        Ok(ModelStep {
            content,
            tool_calls,
        })
    }
}

/// Anthropic Messages API model (Anthropic or compatible gateways).
pub struct AnthropicModel {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    max_tokens: u32,
}

impl AnthropicModel {
    pub fn from_env() -> Result<Self, AgentError> {
        let api_key = env::var("ANTHROPIC_API_KEY")
            .map_err(|_| AgentError::Config("ANTHROPIC_API_KEY is not set".to_string()))?;
        let base_url = env::var("ANTHROPIC_BASE_URL")
            .unwrap_or_else(|_| "https://api.anthropic.com/v1".to_string());
        let model =
            env::var("ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-3-5-sonnet-latest".to_string());
        let max_tokens = env::var("ANTHROPIC_MAX_TOKENS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(4096);

        Ok(Self {
            client: reqwest::Client::new(),
            api_key,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            max_tokens,
        })
    }

    fn to_anthropic_messages(messages: &[Message]) -> (Option<String>, Vec<Value>) {
        let mut system = String::new();
        let mut output: Vec<Value> = Vec::new();

        for message in messages {
            match message.role.as_str() {
                "system" => {
                    if let Some(content) = message.content.as_ref() {
                        if !system.is_empty() {
                            system.push_str("\n\n");
                        }
                        system.push_str(content);
                    }
                }
                "user" => {
                    output.push(json!({
                        "role": "user",
                        "content": [{ "type": "text", "text": message.content.clone().unwrap_or_default() }]
                    }));
                }
                "assistant" => {
                    let mut blocks = Vec::new();
                    if let Some(content) = message.content.as_ref() {
                        if !content.is_empty() {
                            blocks.push(json!({ "type": "text", "text": content }));
                        }
                    }
                    for call in &message.tool_calls {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": call.arguments,
                        }));
                    }
                    output.push(json!({ "role": "assistant", "content": blocks }));
                }
                "tool" => {
                    let block = json!({
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                        "content": message.content.clone().unwrap_or_default(),
                    });

                    // Merge consecutive tool results into one user message.
                    if let Some(last) = output.last_mut() {
                        if last.get("role").and_then(Value::as_str) == Some("user")
                            && last
                                .get("content")
                                .and_then(Value::as_array)
                                .and_then(|blocks| blocks.first())
                                .and_then(|block| block.get("type"))
                                .and_then(Value::as_str)
                                == Some("tool_result")
                        {
                            if let Some(blocks) =
                                last.get_mut("content").and_then(Value::as_array_mut)
                            {
                                blocks.push(block);
                            }
                            continue;
                        }
                    }

                    output.push(json!({
                        "role": "user",
                        "content": [block]
                    }));
                }
                _ => {}
            }
        }

        let system = if system.is_empty() {
            None
        } else {
            Some(system)
        };
        (system, output)
    }

    fn to_anthropic_tools(tools: &[ToolSpec]) -> Vec<Value> {
        tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                })
            })
            .collect()
    }
}

#[async_trait]
impl Model for AnthropicModel {
    async fn next(
        &mut self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<ModelStep, AgentError> {
        let (system, messages) = Self::to_anthropic_messages(messages);
        let mut body = json!({
            "model": self.model,
            "max_tokens": self.max_tokens,
            "messages": messages,
            "tools": Self::to_anthropic_tools(tools),
        });
        if let Some(system) = system {
            body["system"] = json!(system);
        }

        let response = self
            .client
            .post(format!("{}/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&body)
            .send()
            .await
            .map_err(|error| AgentError::Model(error.to_string()))?;

        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| AgentError::Model(error.to_string()))?;

        if !status.is_success() {
            return Err(AgentError::Model(format!("HTTP {status}: {text}")));
        }

        let value: Value = serde_json::from_str(&text)
            .map_err(|error| AgentError::Model(format!("decode response: {error}")))?;

        let mut content = String::new();
        let mut tool_calls = Vec::new();

        if let Some(blocks) = value.get("content").and_then(Value::as_array) {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            if !content.is_empty() {
                                content.push('\n');
                            }
                            content.push_str(text);
                        }
                    }
                    Some("tool_use") => {
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let arguments = block.get("input").cloned().unwrap_or(Value::Null);
                        tool_calls.push(ToolCall {
                            id,
                            name,
                            arguments,
                        });
                    }
                    _ => {}
                }
            }
        }

        Ok(ModelStep {
            content: if content.is_empty() {
                None
            } else {
                Some(content)
            },
            tool_calls,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_token_is_shared() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        clone.cancel();
        assert!(token.is_cancelled());
    }
}
