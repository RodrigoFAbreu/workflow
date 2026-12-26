//! Port of `controller/notify.py`: the Controller as a producer of SignalHub notifications.
//!
//! - `mapping`: the closed table of event types and the `notifications.events` setting;
//! - `event`: identities, the idempotency key and the request body;
//! - `credentials`: where the URL and the API key come from;
//! - `sender`: the queue, the thread that empties it, the retries and the outcome lines;
//! - `transport`: one request, and its result as Python names it;
//! - `installed`: the one notifier of the process, which every caller uses.
//!
//! A notification never steers the lifecycle: nothing here waits without a limit, fails or panics
//! into a caller, takes a lifecycle lock or writes a job record. What was not sent when the process
//! ends is lost; there is no outbox. The API key goes into the `Authorization` header and nowhere
//! else: no `Debug` text, error or log line holds it.

mod credentials;
mod event;
mod installed;
mod mapping;
mod sender;
mod transport;

pub use credentials::{config_dir, find_credentials, redact_url, Credentials, Environment};
pub use event::{
    branch_gate_identity, build_event, context_for, idempotency_key, identity,
    lifecycle_gate_identity, repository_name, sanitize_context, usage_identity,
    usage_paused_identity, Event, Occurrence, DEFAULT_CONTEXT, KEY_LIMIT, LANE,
};
pub use installed::{
    emit, flush, install, installed, note_run_opened, send, summary, uninstall, warn_once,
};
pub use mapping::{
    effective_table, kind_of, resolve, validate_events_mapping, EventsMappingError, Resolved,
    Sources, EVENT_TABLE, KINDS,
};
pub use sender::{
    Notifier, NotifierConfig, Seams, BREAKER_FAILURES, BREAKER_SECONDS, FLUSH_MARGIN_SECONDS,
    INTERRUPTED_FLUSH_SECONDS, NOTIFICATIONS_LOG, QUEUE_LIMIT,
};
pub use transport::{https_transport, Attempt, Outgoing, Transport};

/// The statuses of the outcome lines and the names in [`Notifier::counts`].
pub const SENT: &str = "sent";
pub const DUPLICATE: &str = "duplicate";
pub const CONFLICT: &str = "conflict";
pub const REJECTED: &str = "rejected";
pub const FAILED: &str = "failed";
pub const SKIPPED: &str = "skipped";
pub const DROPPED: &str = "dropped";
pub const NOT_CONFIGURED: &str = "not_configured";
pub const DISABLED: &str = "disabled";
