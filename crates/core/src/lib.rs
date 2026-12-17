//! Domain logic for the storesync point of sale.
//!
//! Everything here is pure: no files, no network, no clock. Money is always
//! integer cents, so totals can be compared to the exact cent.

pub mod cashup;
pub mod money;
pub mod receipt;
pub mod sale;
pub mod sync;
pub mod time;

pub use cashup::CashUp;
pub use money::{format_cents, parse_amount, Cents};
pub use sale::{
    is_valid_id, Cart, CartLine, Customer, PriceList, Product, Sale, SaleError, SaleLine, Tender,
    CENTS_PER_POINT_EARNED, CENTS_PER_POINT_REDEEMED, MAX_QTY,
};
pub use sync::{ApiError, ChainReport, PriceChange, SalesBatch, StoreTotals, SyncReply};
