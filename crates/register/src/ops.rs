//! The register's network commands: pull and sync.

use storesync_core::SalesBatch;

use crate::client::Client;
use crate::db::StoreDb;
use crate::error::{Error, Result};

/// Sales per `POST /sales` request.
pub const BATCH_SIZE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullSummary {
    pub price_version: i64,
    pub products: usize,
    pub customers: usize,
}

/// Downloads prices and loyalty balances and replaces the local copies.
pub fn pull(db: &mut StoreDb, client: &Client) -> Result<PullSummary> {
    let prices = client.prices()?;
    let customers = client.customers()?;
    db.apply_pull(&prices, &customers)?;
    Ok(PullSummary {
        price_version: prices.version,
        products: prices.products.len(),
        customers: customers.len(),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncSummary {
    pub sent: usize,
    pub accepted: usize,
    pub duplicates: usize,
}

/// Sends pending sales (or, with `resend_all`, every sale) in batches and
/// marks each batch synced once head office has stored it.
///
/// Safe to repeat: head office ignores sales it already has, so a crash
/// between its commit and ours only causes a harmless resend.
pub fn sync(db: &mut StoreDb, client: &Client, resend_all: bool, now: i64) -> Result<SyncSummary> {
    let sales = if resend_all {
        db.all_sales()?
    } else {
        db.pending()?
    };
    let mut summary = SyncSummary::default();
    for chunk in sales.chunks(BATCH_SIZE) {
        let batch = SalesBatch {
            store_id: db.store_id().to_string(),
            sales: chunk.to_vec(),
        };
        let reply = client.send_sales(&batch)?;
        if reply.accepted + reply.duplicates != chunk.len() {
            return Err(Error::Http(format!(
                "head office acknowledged {} of {} sales",
                reply.accepted + reply.duplicates,
                chunk.len()
            )));
        }
        let ids: Vec<i64> = chunk.iter().map(|s| s.store_sale_id).collect();
        db.mark_synced(&ids, &reply.balances, now)?;
        summary.sent += chunk.len();
        summary.accepted += reply.accepted;
        summary.duplicates += reply.duplicates;
    }
    Ok(summary)
}
