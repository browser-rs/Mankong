//! CEF host and CDP session.
//!
//! Phase 0 keeps this crate intentionally thin: the desktop binary still talks
//! to `cef` directly. As the CDP layer lands, move the raw calls into
//! `cdp_raw.rs` and expose a safe `CdpSession` from here.

use mk_proto::TabId;

/// Errors surfaced by the CDP layer.
#[derive(Debug, thiserror::Error)]
pub enum CdpError {
    #[error("browser is not ready")]
    NotReady,
    #[error("request timed out: {method}")]
    Timeout { method: String },
    #[error("failed to enqueue a CDP message")]
    SendFailed,
    #[error("tab or target has been detached")]
    Detached,
    #[error("protocol error {code}: {message}")]
    Protocol { code: i64, message: String },
    #[error("navigation aborted")]
    NavigationAborted,
    #[error("too many in-flight requests")]
    Busy,
    #[error("session closed")]
    Closed,
}

/// Placeholder for the per-tab CDP session.
pub struct CdpSession {
    pub tab: TabId,
}

impl CdpSession {
    pub fn new(tab: TabId) -> Self {
        Self { tab }
    }
}
