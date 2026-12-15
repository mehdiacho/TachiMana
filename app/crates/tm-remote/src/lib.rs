//! NAS storage for TachiMana (PLAN §P6.3, Master Blueprint Phase 1): Mihon-compatible names,
//! pluggable storage backends (`LocalMount`, `WebDav`, `DualBackend`), HTTP `Range` CBZ streaming,
//! sliding-window prefetcher, Idle TTL Decay & pinning, remote index, read mirror and upload queue.

pub mod backend;
#[cfg(feature = "fake-server")]
pub mod fake;
pub mod index;
pub mod mirror;
pub mod names;
pub mod prefetch;
pub mod stream;
pub mod upload;
pub mod webdav;

pub use backend::{
    Backend, DualBackend, EndpointMode, LocalMount, SingleBackend, DEFAULT_LAN_PROBE_TIMEOUT,
};
pub use index::{Lookup, RemoteIndex};
pub use mirror::{EvictionReport, Mirror, DEFAULT_IDLE_TTL_DAYS};
pub use prefetch::{PrefetchStats, Prefetcher};
pub use stream::{RemoteCbzStream, StreamOpen, StreamPageEntry};
pub use upload::{Role, UploadJob, UploadQueue, UploadStatus};
pub use webdav::{RangeResponse, RemoteEntry, WebDav, WebDavConfig};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Server(String),
    #[error("Couldn't reach the server: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
    #[error(transparent)]
    Archive(#[from] tm_archive::ArchiveError),
}

pub type Result<T> = std::result::Result<T, Error>;
