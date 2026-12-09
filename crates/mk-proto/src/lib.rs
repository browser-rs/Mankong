//! Shared protocol types between the browser shell, the agent, and external clients.
//!
//! This crate must stay free of CEF/winit dependencies so it can be reused by
//! `host-cdp`, the CLI, and tests.

use serde::{Deserialize, Serialize};

/// Version of the in-page agent protocol.
pub const PAGE_PROTOCOL_VERSION: u32 = 0;

/// Version of the local automation bridge.
pub const BRIDGE_PROTOCOL_VERSION: u32 = 0;

/// A stable reference to an element observed in a page snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ElementRef(pub String);

impl ElementRef {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

/// A rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Minimal tab identity shared across layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabId(pub u64);

/// Events emitted by a browser host implementation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    Ready,
    Navigated {
        tab: TabId,
        url: String,
    },
    TitleChanged {
        tab: TabId,
        title: String,
    },
    LoadState {
        tab: TabId,
        loading: bool,
    },
    Console {
        tab: TabId,
        level: String,
        message: String,
    },
    Crashed {
        tab: TabId,
        reason: String,
    },
}
