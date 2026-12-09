//! Tool registry exposed to the agent loop.
//!
//! Tools are thin wrappers over `mk-host-cef`'s `PageSession`; every side
//! effect still goes through the CDP action + verification path.

use std::sync::Arc;

use async_trait::async_trait;
use mk_host_cef::{CdpSession, PageSession};
use mk_page::Action;
use mk_proto::ElementRef;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

#[async_trait]
pub trait ApprovalGate: Send + Sync {
    async fn approve(&self, tool: &str, arguments: &Value) -> ApprovalDecision;
}

pub struct AutoApprove;

#[async_trait]
impl ApprovalGate for AutoApprove {
    async fn approve(&self, _tool: &str, _arguments: &Value) -> ApprovalDecision {
        ApprovalDecision::Allow
    }
}

#[derive(Clone)]
pub struct ToolContext {
    pub page: Arc<PageSession>,
    pub session: CdpSession,
    pub tab: usize,
    pub approval: Arc<dyn ApprovalGate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolResult {
    pub ok: bool,
    pub data: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ToolResult {
    fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data,
            error: None,
        }
    }

    fn error(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: Value::Null,
            error: Some(error.into()),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.ok
    }
}

/// Tool catalog shown to the model.
pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "observe",
            description: "Read the current page: URL, title, visible text, interactive elements with refs, and an accessibility outline.",
            parameters: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        },
        ToolSpec {
            name: "click",
            description: "Click an element by ref. Uses a real mouse event and verifies the page changed.",
            parameters: json!({
                "type": "object",
                "properties": { "ref": { "type": "string" } },
                "required": ["ref"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "type_text",
            description: "Focus an element and insert text without clearing its current value.",
            parameters: json!({
                "type": "object",
                "properties": { "ref": { "type": "string" }, "text": { "type": "string" } },
                "required": ["ref", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "fill",
            description: "Clear an input and insert text.",
            parameters: json!({
                "type": "object",
                "properties": { "ref": { "type": "string" }, "text": { "type": "string" } },
                "required": ["ref", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "select",
            description: "Set a select element's value and dispatch input/change events.",
            parameters: json!({
                "type": "object",
                "properties": { "ref": { "type": "string" }, "value": { "type": "string" } },
                "required": ["ref", "value"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "hover",
            description: "Move the mouse over an element.",
            parameters: json!({
                "type": "object",
                "properties": { "ref": { "type": "string" } },
                "required": ["ref"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "scroll",
            description: "Scroll the page vertically by dy pixels.",
            parameters: json!({
                "type": "object",
                "properties": { "dy": { "type": "integer" } },
                "required": ["dy"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "press_key",
            description: "Press a key: Enter, Escape, Tab, Backspace, ArrowUp/Down/Left/Right.",
            parameters: json!({
                "type": "object",
                "properties": { "key": { "type": "string" } },
                "required": ["key"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "navigate",
            description: "Navigate the current tab to a URL.",
            parameters: json!({
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "wait",
            description: "Wait for a number of milliseconds.",
            parameters: json!({
                "type": "object",
                "properties": { "ms": { "type": "integer" } },
                "required": ["ms"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "finish",
            description: "Finish the task with a concise summary.",
            parameters: json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } },
                "required": ["summary"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Tools that mutate page state or navigate need an explicit user decision.
pub fn requires_approval(name: &str) -> bool {
    !matches!(name, "observe" | "wait" | "finish")
}

pub async fn execute(ctx: &ToolContext, call: &ToolCall) -> ToolResult {
    if requires_approval(&call.name) {
        match ctx.approval.approve(&call.name, &call.arguments).await {
            ApprovalDecision::Allow => {}
            ApprovalDecision::Deny => {
                return ToolResult::error(format!("user denied {}", call.name));
            }
        }
    }

    match call.name.as_str() {
        "observe" => match ctx.page.observe().await {
            Ok(observation) => match serde_json::to_value(observation) {
                Ok(value) => ToolResult::ok(value),
                Err(error) => ToolResult::error(format!("encode observation: {error}")),
            },
            Err(error) => ToolResult::error(error.to_string()),
        },
        "click" => {
            let element = match element_ref(&call.arguments) {
                Ok(element) => element,
                Err(error) => return ToolResult::error(error),
            };
            action_result(ctx, Action::Click { element }).await
        }
        "type_text" => {
            let Some((element, text)) = element_and_text(&call.arguments) else {
                return ToolResult::error("type_text requires ref and text");
            };
            action_result(ctx, Action::Type { element, text }).await
        }
        "fill" => {
            let Some((element, text)) = element_and_text(&call.arguments) else {
                return ToolResult::error("fill requires ref and text");
            };
            action_result(ctx, Action::Fill { element, text }).await
        }
        "select" => {
            let element = match element_ref(&call.arguments) {
                Ok(element) => element,
                Err(error) => return ToolResult::error(error),
            };
            let Some(value) = call.arguments.get("value").and_then(Value::as_str) else {
                return ToolResult::error("select requires value");
            };
            action_result(
                ctx,
                Action::Select {
                    element,
                    value: value.to_string(),
                },
            )
            .await
        }
        "hover" => {
            let element = match element_ref(&call.arguments) {
                Ok(element) => element,
                Err(error) => return ToolResult::error(error),
            };
            action_result(ctx, Action::Hover { element }).await
        }
        "scroll" => {
            let Some(dy) = call.arguments.get("dy").and_then(Value::as_i64) else {
                return ToolResult::error("scroll requires dy");
            };
            action_result(ctx, Action::Scroll { dy: dy as i32 }).await
        }
        "press_key" => {
            let Some(key) = call.arguments.get("key").and_then(Value::as_str) else {
                return ToolResult::error("press_key requires key");
            };
            action_result(
                ctx,
                Action::PressKey {
                    key: key.to_string(),
                },
            )
            .await
        }
        "navigate" => {
            let Some(url) = call.arguments.get("url").and_then(Value::as_str) else {
                return ToolResult::error("navigate requires url");
            };
            match ctx
                .session
                .send("Page.navigate", json!({ "url": url }))
                .await
            {
                Ok(value) => ToolResult::ok(value),
                Err(error) => ToolResult::error(error.to_string()),
            }
        }
        "wait" => {
            let ms = call
                .arguments
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(200)
                .min(10_000);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            ToolResult::ok(json!({ "waited_ms": ms }))
        }
        "finish" => {
            let summary = call
                .arguments
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("done");
            ToolResult::ok(json!({ "summary": summary }))
        }
        other => ToolResult::error(format!("unknown tool: {other}")),
    }
}

async fn action_result(ctx: &ToolContext, action: Action) -> ToolResult {
    match ctx.page.act(action).await {
        Ok(verdict) => match serde_json::to_value(verdict) {
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(format!("encode verdict: {error}")),
        },
        Err(error) => ToolResult::error(error.to_string()),
    }
}

fn element_ref(arguments: &Value) -> Result<ElementRef, String> {
    arguments
        .get("ref")
        .and_then(Value::as_str)
        .map(|value| ElementRef::new(value.to_string()))
        .ok_or_else(|| "missing ref".to_string())
}

fn element_and_text(arguments: &Value) -> Option<(ElementRef, String)> {
    let element = element_ref(arguments).ok()?;
    let text = arguments.get("text").and_then(Value::as_str)?;
    Some((element, text.to_string()))
}
