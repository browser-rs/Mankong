//! CEF host and CDP session.
//!
//! The desktop shell owns the CEF client/handlers; this crate provides the
//! per-tab CDP session that the agent tools will use.

mod cdp;
mod page;

pub use cdp::{CdpBinding, CdpError, CdpEvent, CdpSession};
pub use page::{act, observe, PageSession};
