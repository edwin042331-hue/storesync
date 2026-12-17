//! Store register: keeps its own SQLite file, sells offline and syncs sales
//! to head office when asked.
//!
//! The binary (`register`) is a thin argument parser over this library, so
//! every command can be exercised from tests without a terminal.

pub mod client;
pub mod db;
pub mod error;
pub mod ops;
pub mod session;

pub use client::Client;
pub use db::StoreDb;
pub use error::{Error, Result};
pub use ops::{pull, sync, PullSummary, SyncSummary};
pub use session::{Reply, Session};

/// Current time as unix seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
