//! Page-side protocol: observation, actions, and verification.
//!
//! The actual JavaScript bridge is injected by `mk-host-cef` / `host-cdp`.
//! This crate holds the Rust-side shapes so tools and tests agree on them.

use mk_proto::{ElementRef, Rect};
use serde::{Deserialize, Serialize};

/// One interactive element in a page observation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Element {
    #[serde(rename = "ref")]
    pub reference: ElementRef,
    pub role: String,
    pub name: String,
    pub tag: String,
    pub bbox: Option<Rect>,
    pub enabled: bool,
    pub visible: bool,
    pub value: Option<String>,
}

/// Structured observation of the current page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    /// Increments on navigation or a significant DOM change.
    pub epoch: u64,
    pub url: String,
    pub title: String,
    pub ready_state: String,
    pub elements: Vec<Element>,
    /// Compressed visible text, budgeted by the host.
    pub text: String,
}

/// An action requested by the agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Click { element: ElementRef },
    Type { element: ElementRef, text: String },
    Fill { element: ElementRef, text: String },
    Select { element: ElementRef, value: String },
    Hover { element: ElementRef },
    Scroll { dy: i32 },
    PressKey { key: String },
}

/// Result of verifying an action.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Verdict {
    Verified { changes: Vec<String> },
    Unchanged,
    Diverged { reason: String },
    StaleRef { element: ElementRef, epoch: u64 },
}

impl Observation {
    pub fn find(&self, reference: &ElementRef) -> Option<&Element> {
        self.elements.iter().find(|e| &e.reference == reference)
    }
}
