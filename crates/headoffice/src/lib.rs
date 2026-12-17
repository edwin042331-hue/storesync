//! Head office: publishes prices and loyalty balances, receives every
//! store's sales and reports chain totals.

pub mod api;
pub mod html;
pub mod server;
pub mod store;

pub use server::Server;
pub use store::{Error, HeadOffice};

/// Current time as unix seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
