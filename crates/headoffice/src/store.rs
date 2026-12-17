//! Head office's SQLite database: catalog, loyalty balances and every sale
//! received from the stores.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use storesync_core::{
    is_valid_id, CashUp, ChainReport, Customer, PriceChange, PriceList, Product, Sale, SalesBatch,
    StoreTotals, SyncReply, CENTS_PER_POINT_EARNED,
};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS products (
    sku         TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    price_cents INTEGER NOT NULL CHECK (price_cents >= 0)
);
-- Every price change, for audit. `version` is the price list version it created.
CREATE TABLE IF NOT EXISTS price_changes (
    version     INTEGER PRIMARY KEY,
    sku         TEXT NOT NULL REFERENCES products (sku),
    old_cents   INTEGER NOT NULL,
    new_cents   INTEGER NOT NULL,
    changed_at  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS customers (
    id     TEXT PRIMARY KEY,
    name   TEXT NOT NULL,
    points INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sales (
    store_id         TEXT NOT NULL,
    store_sale_id    INTEGER NOT NULL,
    created_at       INTEGER NOT NULL,
    received_at      INTEGER NOT NULL,
    price_version    INTEGER NOT NULL,
    customer_id      TEXT REFERENCES customers (id),
    gross_cents      INTEGER NOT NULL,
    discount_cents   INTEGER NOT NULL,
    points_redeemed  INTEGER NOT NULL,
    redemption_cents INTEGER NOT NULL,
    total_cents      INTEGER NOT NULL,
    cash_cents       INTEGER NOT NULL,
    card_cents       INTEGER NOT NULL,
    change_cents     INTEGER NOT NULL,
    points_earned    INTEGER NOT NULL,
    PRIMARY KEY (store_id, store_sale_id),
    CHECK (gross_cents - discount_cents - redemption_cents = total_cents),
    CHECK (cash_cents + card_cents = total_cents)
);
CREATE TABLE IF NOT EXISTS sale_lines (
    store_id         TEXT NOT NULL,
    store_sale_id    INTEGER NOT NULL,
    line_no          INTEGER NOT NULL,
    sku              TEXT NOT NULL,
    name             TEXT NOT NULL,
    qty              INTEGER NOT NULL CHECK (qty > 0),
    unit_price_cents INTEGER NOT NULL,
    discount_cents   INTEGER NOT NULL,
    PRIMARY KEY (store_id, store_sale_id, line_no),
    FOREIGN KEY (store_id, store_sale_id) REFERENCES sales (store_id, store_sale_id)
);
"#;

/// Largest accepted price, RD$10,000,000.00; keeps every sum far from overflow.
pub const MAX_PRICE_CENTS: i64 = 1_000_000_000;

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Io(std::io::Error),
    /// The request is well formed but breaks a rule (HTTP 422).
    Invalid(String),
    /// Unknown SKU or customer (HTTP 404).
    NotFound(String),
    /// A sale id already used for a different sale (HTTP 409).
    Conflict(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(e) => write!(f, "database error: {e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Invalid(m) | Error::NotFound(m) | Error::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::Invalid(msg.into())
}

pub struct HeadOffice {
    conn: Connection,
}

impl HeadOffice {
    /// Opens (or creates) the head office database, in WAL mode with
    /// `synchronous = FULL`.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(invalid(format!(
                "could not enable WAL (journal_mode is {mode})"
            )));
        }
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(HeadOffice { conn })
    }

    /// True until a catalog has been loaded.
    pub fn is_empty(&self) -> Result<bool> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM products", [], |r| r.get(0))?;
        Ok(n == 0)
    }

    /// Loads a catalog and customers into an empty database (price list v1).
    pub fn seed(&mut self, catalog: &[Product], customers: &[Customer]) -> Result<()> {
        if !self.is_empty()? {
            return Err(invalid("database already has a catalog"));
        }
        for p in catalog {
            if !is_valid_id(&p.sku) || !(0..=MAX_PRICE_CENTS).contains(&p.price_cents) {
                return Err(invalid(format!("bad product in seed: {p:?}")));
            }
        }
        for c in customers {
            if !is_valid_id(&c.id) || c.points < 0 {
                return Err(invalid(format!("bad customer in seed: {c:?}")));
            }
        }
        let tx = self.conn.transaction()?;
        for p in catalog {
            tx.execute(
                "INSERT INTO products (sku, name, price_cents) VALUES (?1, ?2, ?3)",
                params![p.sku, p.name, p.price_cents],
            )
            .map_err(|e| invalid(format!("seed product {}: {e}", p.sku)))?;
        }
        for c in customers {
            tx.execute(
                "INSERT INTO customers (id, name, points) VALUES (?1, ?2, ?3)",
                params![c.id, c.name, c.points],
            )
            .map_err(|e| invalid(format!("seed customer {}: {e}", c.id)))?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('price_version', 1)
             ON CONFLICT (key) DO UPDATE SET value = 1",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Seeds from `dir/catalog.json` and `dir/customers.json` when the
    /// database is empty. Returns whether it seeded.
    pub fn seed_from_dir(&mut self, dir: &Path) -> Result<bool> {
        if !self.is_empty()? {
            return Ok(false);
        }
        let read = |name: &str| -> Result<String> {
            std::fs::read_to_string(dir.join(name))
                .map_err(|e| invalid(format!("{}: {e}", dir.join(name).display())))
        };
        let catalog: Vec<Product> = serde_json::from_str(&read("catalog.json")?)
            .map_err(|e| invalid(format!("catalog.json: {e}")))?;
        let customers: Vec<Customer> = serde_json::from_str(&read("customers.json")?)
            .map_err(|e| invalid(format!("customers.json: {e}")))?;
        self.seed(&catalog, &customers)?;
        Ok(true)
    }

    pub fn price_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'price_version'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn price_list(&self) -> Result<PriceList> {
        let mut stmt = self
            .conn
            .prepare("SELECT sku, name, price_cents FROM products ORDER BY sku")?;
        let products = stmt
            .query_map([], |r| {
                Ok(Product {
                    sku: r.get(0)?,
                    name: r.get(1)?,
                    price_cents: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(PriceList {
            version: self.price_version()?,
            products,
        })
    }

    pub fn customers(&self) -> Result<Vec<Customer>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, points FROM customers ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Customer {
                id: r.get(0)?,
                name: r.get(1)?,
                points: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Changes one price. A real change bumps the price list version and is
    /// recorded in `price_changes`; setting the same price changes nothing.
    pub fn change_price(&mut self, change: &PriceChange, now: i64) -> Result<PriceList> {
        if !(0..=MAX_PRICE_CENTS).contains(&change.price_cents) {
            return Err(invalid(format!(
                "price must be 0 to {MAX_PRICE_CENTS} cents, got {}",
                change.price_cents
            )));
        }
        let tx = self.conn.transaction()?;
        let old: i64 = tx
            .query_row(
                "SELECT price_cents FROM products WHERE sku = ?1",
                [&change.sku],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("unknown SKU {}", change.sku)))?;
        if old != change.price_cents {
            tx.execute(
                "UPDATE products SET price_cents = ?2 WHERE sku = ?1",
                params![change.sku, change.price_cents],
            )?;
            tx.execute(
                "UPDATE meta SET value = value + 1 WHERE key = 'price_version'",
                [],
            )?;
            tx.execute(
                "INSERT INTO price_changes (version, sku, old_cents, new_cents, changed_at)
                 SELECT value, ?1, ?2, ?3, ?4 FROM meta WHERE key = 'price_version'",
                params![change.sku, old, change.price_cents, now],
            )?;
        }
        tx.commit()?;
        self.price_list()
    }

    /// Stores a batch of sales from one store, all or nothing.
    ///
    /// A sale already received with the same `(store_id, store_sale_id)` and
    /// the same contents is counted as a duplicate and changes nothing; the
    /// same id with different contents is a conflict and rejects the batch.
    /// New sales move their customer's balance by earned minus redeemed.
    pub fn receive(&mut self, batch: &SalesBatch, now: i64) -> Result<SyncReply> {
        if !is_valid_id(&batch.store_id) {
            return Err(invalid(format!("bad store id {:?}", batch.store_id)));
        }
        for sale in &batch.sales {
            validate_sale(&batch.store_id, sale)?;
        }
        let tx = self.conn.transaction()?;
        let mut reply = SyncReply::default();
        for sale in &batch.sales {
            if let Some(customer) = &sale.customer_id {
                let known: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM customers WHERE id = ?1)",
                    [customer],
                    |r| r.get(0),
                )?;
                if !known {
                    return Err(Error::NotFound(format!(
                        "store {} sale {}: unknown customer {customer}",
                        sale.store_id, sale.store_sale_id
                    )));
                }
            }
            let inserted = tx.execute(
                "INSERT INTO sales (store_id, store_sale_id, created_at, received_at,
                     price_version, customer_id, gross_cents, discount_cents,
                     points_redeemed, redemption_cents, total_cents, cash_cents,
                     card_cents, change_cents, points_earned)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT (store_id, store_sale_id) DO NOTHING",
                params![
                    sale.store_id,
                    sale.store_sale_id,
                    sale.created_at,
                    now,
                    sale.price_version,
                    sale.customer_id,
                    sale.gross_cents,
                    sale.discount_cents,
                    sale.points_redeemed,
                    sale.redemption_cents,
                    sale.total_cents,
                    sale.cash_cents,
                    sale.card_cents,
                    sale.change_cents,
                    sale.points_earned,
                ],
            );
            let inserted = inserted?;
            if inserted == 0 {
                if !same_as_stored(&tx, sale)? {
                    return Err(Error::Conflict(format!(
                        "store {} sale {} was already received with different contents",
                        sale.store_id, sale.store_sale_id
                    )));
                }
                reply.duplicates += 1;
                continue;
            }
            for (i, l) in sale.lines.iter().enumerate() {
                tx.execute(
                    "INSERT INTO sale_lines (store_id, store_sale_id, line_no, sku, name,
                         qty, unit_price_cents, discount_cents)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        sale.store_id,
                        sale.store_sale_id,
                        i as i64 + 1,
                        l.sku,
                        l.name,
                        l.qty,
                        l.unit_price_cents,
                        l.discount_cents
                    ],
                )?;
            }
            if let Some(customer) = &sale.customer_id {
                tx.execute(
                    "UPDATE customers SET points = points + ?2 - ?3 WHERE id = ?1",
                    params![customer, sale.points_earned, sale.points_redeemed],
                )?;
            }
            reply.accepted += 1;
        }
        for customer in batch.sales.iter().filter_map(|s| s.customer_id.as_ref()) {
            if !reply.balances.contains_key(customer) {
                let points: i64 = tx.query_row(
                    "SELECT points FROM customers WHERE id = ?1",
                    [customer],
                    |r| r.get(0),
                )?;
                reply.balances.insert(customer.clone(), points);
            }
        }
        tx.commit()?;
        Ok(reply)
    }

    /// Totals per store and for the whole chain, for one UTC day or all time.
    pub fn report(&self, date: Option<&str>) -> Result<ChainReport> {
        let mut stmt = self.conn.prepare(
            "SELECT store_id, COUNT(*), SUM(gross_cents), SUM(discount_cents),
                    SUM(redemption_cents), SUM(total_cents), SUM(cash_cents),
                    SUM(card_cents), SUM(points_earned), SUM(points_redeemed)
             FROM sales WHERE ?1 IS NULL OR date(created_at, 'unixepoch') = ?1
             GROUP BY store_id ORDER BY store_id",
        )?;
        let stores: Vec<StoreTotals> = stmt
            .query_map([date], |r| {
                Ok(StoreTotals {
                    store_id: r.get(0)?,
                    totals: CashUp {
                        sales: r.get(1)?,
                        gross_cents: r.get(2)?,
                        discount_cents: r.get(3)?,
                        redemption_cents: r.get(4)?,
                        total_cents: r.get(5)?,
                        cash_cents: r.get(6)?,
                        card_cents: r.get(7)?,
                        points_earned: r.get(8)?,
                        points_redeemed: r.get(9)?,
                    },
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut chain = CashUp::default();
        for s in &stores {
            chain.merge(&s.totals);
        }
        Ok(ChainReport {
            date: date.map(str::to_string),
            stores,
            chain,
        })
    }

    /// Sales received from one store, in store order (for tests and audits).
    pub fn sale_count(&self, store_id: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sales WHERE store_id = ?1",
            [store_id],
            |r| r.get(0),
        )?)
    }
}

/// Head office re-checks every rule the register applied: it never trusts
/// a store's arithmetic or loyalty figures.
fn validate_sale(store_id: &str, sale: &Sale) -> Result<()> {
    let id = format!("store {} sale {}", sale.store_id, sale.store_sale_id);
    if sale.store_id != store_id {
        return Err(invalid(format!("{id} is in a batch from store {store_id}")));
    }
    if sale.store_sale_id <= 0 {
        return Err(invalid(format!("{id}: store_sale_id must be positive")));
    }
    if sale.lines.is_empty() {
        return Err(invalid(format!("{id} has no lines")));
    }
    for l in &sale.lines {
        if !is_valid_id(&l.sku)
            || l.qty <= 0
            || !(0..=MAX_PRICE_CENTS).contains(&l.unit_price_cents)
            || !(0..=l.unit_price_cents * l.qty).contains(&l.discount_cents)
        {
            return Err(invalid(format!("{id} has a bad line: {l:?}")));
        }
    }
    if !sale.is_consistent() {
        return Err(invalid(format!("{id} does not add up")));
    }
    let expected_points = match &sale.customer_id {
        Some(c) if !is_valid_id(c) => return Err(invalid(format!("{id}: bad customer id"))),
        Some(_) => sale.total_cents / CENTS_PER_POINT_EARNED,
        None if sale.points_redeemed > 0 => {
            return Err(invalid(format!("{id} redeems points without a customer")))
        }
        None => 0,
    };
    if sale.points_earned != expected_points {
        return Err(invalid(format!(
            "{id} earns {} points, the rule gives {expected_points}",
            sale.points_earned
        )));
    }
    Ok(())
}

fn same_as_stored(conn: &Connection, sale: &Sale) -> Result<bool> {
    type Header = (i64, i64, Option<String>, [i64; 9], i64);
    let stored: Header = conn.query_row(
        "SELECT created_at, price_version, customer_id, gross_cents, discount_cents,
                points_redeemed, redemption_cents, total_cents, cash_cents, card_cents,
                change_cents, points_earned,
                (SELECT COUNT(*) FROM sale_lines l
                 WHERE l.store_id = s.store_id AND l.store_sale_id = s.store_sale_id)
         FROM sales s WHERE store_id = ?1 AND store_sale_id = ?2",
        params![sale.store_id, sale.store_sale_id],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                [
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                ],
                r.get(12)?,
            ))
        },
    )?;
    let incoming: Header = (
        sale.created_at,
        sale.price_version,
        sale.customer_id.clone(),
        [
            sale.gross_cents,
            sale.discount_cents,
            sale.points_redeemed,
            sale.redemption_cents,
            sale.total_cents,
            sale.cash_cents,
            sale.card_cents,
            sale.change_cents,
            sale.points_earned,
        ],
        sale.lines.len() as i64,
    );
    Ok(stored == incoming)
}
