//! Distributed download routing policy engine (`queue/2` & `download-worker/1`, blueprint §5).
//!
//! Pure Rust (no UI/Tauri imports) with deterministic rule evaluation verified by shared golden
//! vectors in `docs/protocol/vectors/queue-2/routing-rules.json`.

pub mod outbox;
pub mod queue;
pub mod rules;
pub mod wol;

pub use outbox::{PendingJob, PendingOutbox};
pub use queue::{ChapterCompletion, QueueItem, QueueStatus, SharedQueue};
pub use rules::{
    evaluate, NetworkState, OfflineFallback, RouteAction, RoutingConfig, RoutingContext,
    RoutingPreset, RoutingRule,
};
pub use wol::{build_magic_packet, parse_mac, send_wol};

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Remote storage error: {0}")]
    Remote(#[from] tm_remote::Error),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, RouterError>;
