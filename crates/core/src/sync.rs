//! Messages exchanged between registers and head office over HTTP/JSON.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cashup::CashUp;
use crate::money::Cents;
use crate::sale::Sale;

/// Body of `POST /sales`: sales from a single store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesBatch {
    pub store_id: String,
    pub sales: Vec<Sale>,
}

/// Reply to `POST /sales`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReply {
    /// Sales stored for the first time.
    pub accepted: usize,
    /// Sales head office already had, matched by `(store_id, store_sale_id)`.
    pub duplicates: usize,
    /// Head office balance of every customer named in the batch, after it was applied.
    pub balances: BTreeMap<String, i64>,
}

/// Body of `POST /prices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceChange {
    pub sku: String,
    pub price_cents: Cents,
}

/// One store's line in the head office report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreTotals {
    pub store_id: String,
    pub totals: CashUp,
}

/// Body of `GET /report.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainReport {
    /// `YYYY-MM-DD` when the report covers one UTC day, `None` for all time.
    pub date: Option<String>,
    pub stores: Vec<StoreTotals>,
    pub chain: CashUp,
}

/// Error body returned by head office with any 4xx/5xx status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sale::{Cart, Product, Tender};

    #[test]
    fn batch_round_trips_through_json() {
        let mut cart = Cart::default();
        cart.add(
            &Product {
                sku: "P001".into(),
                name: "Rice 5 lb".into(),
                price_cents: 32_500,
            },
            1,
        )
        .unwrap();
        cart.pay(Tender::Card, 32_500).unwrap();
        let mut sale = cart.checkout("S01", 1_700_000_000, 3, None).unwrap();
        sale.store_sale_id = 1;
        let batch = SalesBatch {
            store_id: "S01".into(),
            sales: vec![sale],
        };
        let json = serde_json::to_string(&batch).unwrap();
        assert!(json.contains("\"total_cents\":32500"), "{json}");
        let back: SalesBatch = serde_json::from_str(&json).unwrap();
        assert_eq!(back, batch);
        assert_eq!(serde_json::to_string(&Tender::Cash).unwrap(), "\"cash\"");
    }
}
