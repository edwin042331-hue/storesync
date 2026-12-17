//! The store's SQLite file: price list, known loyalty balances and every sale.
//!
//! Durability rules: WAL journal with `synchronous = FULL`, and a sale is
//! written together with its lines in one transaction, so a crash leaves
//! either the whole sale or none of it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Row, ToSql};
use storesync_core::{is_valid_id, CashUp, Customer, PriceList, Product, Sale, SaleLine};

use crate::error::{Error, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS products (
    sku         TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    price_cents INTEGER NOT NULL CHECK (price_cents >= 0)
);
-- Balance as last reported by head office. Sales not yet synced are
-- added on top when a balance is read (see `customer`).
CREATE TABLE IF NOT EXISTS customers (
    id     TEXT PRIMARY KEY,
    name   TEXT NOT NULL,
    points INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sales (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at       INTEGER NOT NULL,
    price_version    INTEGER NOT NULL,
    customer_id      TEXT,
    gross_cents      INTEGER NOT NULL,
    discount_cents   INTEGER NOT NULL,
    points_redeemed  INTEGER NOT NULL,
    redemption_cents INTEGER NOT NULL,
    total_cents      INTEGER NOT NULL,
    cash_cents       INTEGER NOT NULL,
    card_cents       INTEGER NOT NULL,
    change_cents     INTEGER NOT NULL,
    points_earned    INTEGER NOT NULL,
    synced_at        INTEGER,
    CHECK (gross_cents - discount_cents - redemption_cents = total_cents),
    CHECK (cash_cents + card_cents = total_cents)
);
CREATE INDEX IF NOT EXISTS sales_pending ON sales (id) WHERE synced_at IS NULL;
CREATE TABLE IF NOT EXISTS sale_lines (
    sale_id          INTEGER NOT NULL REFERENCES sales (id),
    line_no          INTEGER NOT NULL,
    sku              TEXT NOT NULL,
    name             TEXT NOT NULL,
    qty              INTEGER NOT NULL CHECK (qty > 0),
    unit_price_cents INTEGER NOT NULL,
    discount_cents   INTEGER NOT NULL,
    PRIMARY KEY (sale_id, line_no)
);
"#;

const SALE_COLUMNS: &str = "id, created_at, price_version, customer_id, gross_cents, \
     discount_cents, points_redeemed, redemption_cents, total_cents, cash_cents, \
     card_cents, change_cents, points_earned";

/// One store's database.
pub struct StoreDb {
    conn: Connection,
    store_id: String,
}

impl StoreDb {
    /// Opens (or creates) the store file.
    ///
    /// A new file needs `store_id`; an existing one remembers its store and
    /// refuses to be opened as a different one.
    pub fn open(path: &Path, store_id: Option<&str>) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Invalid(format!(
                "could not enable WAL on {} (journal_mode is {mode})",
                path.display()
            )));
        }
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SCHEMA)?;

        let stored: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'store_id'", [], |r| {
                r.get(0)
            })
            .optional()?;
        let store_id = match (stored, store_id) {
            (Some(stored), None) => stored,
            (Some(stored), Some(given)) if stored == given => stored,
            (Some(stored), Some(given)) => {
                return Err(Error::Invalid(format!(
                    "{} belongs to store {stored}, not {given}",
                    path.display()
                )))
            }
            (None, Some(given)) => {
                if !is_valid_id(given) {
                    return Err(Error::Invalid(format!(
                        "bad store id {given:?}: use 1-32 letters, digits, - or _"
                    )));
                }
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES ('store_id', ?1)",
                    [given],
                )?;
                given.to_string()
            }
            (None, None) => {
                return Err(Error::Invalid(format!(
                    "{} is a new store database: pass --store ID",
                    path.display()
                )))
            }
        };
        Ok(StoreDb { conn, store_id })
    }

    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    /// Version of the price list last pulled, 0 if never pulled.
    pub fn price_version(&self) -> Result<i64> {
        let v: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'price_version'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    pub fn product(&self, sku: &str) -> Result<Option<Product>> {
        Ok(self
            .conn
            .query_row(
                "SELECT sku, name, price_cents FROM products WHERE sku = ?1",
                [sku],
                product_from_row,
            )
            .optional()?)
    }

    pub fn products(&self) -> Result<Vec<Product>> {
        let mut stmt = self
            .conn
            .prepare("SELECT sku, name, price_cents FROM products ORDER BY sku")?;
        let rows = stmt.query_map([], product_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A customer with the balance this register knows: head office's last
    /// figure plus the points earned and minus the points redeemed in sales
    /// that have not been synced yet.
    pub fn customer(&self, id: &str) -> Result<Option<Customer>> {
        Ok(self
            .conn
            .query_row(
                "SELECT c.id, c.name, c.points + COALESCE((
                     SELECT SUM(s.points_earned - s.points_redeemed) FROM sales s
                     WHERE s.customer_id = c.id AND s.synced_at IS NULL), 0)
                 FROM customers c WHERE c.id = ?1",
                [id],
                |r| {
                    Ok(Customer {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        points: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Replaces the local price list and loyalty balances with head office's.
    pub fn apply_pull(&mut self, prices: &PriceList, customers: &[Customer]) -> Result<()> {
        for p in &prices.products {
            if !is_valid_id(&p.sku) || p.price_cents < 0 {
                return Err(Error::Invalid(format!(
                    "head office sent a bad product: {p:?}"
                )));
            }
        }
        for c in customers {
            if !is_valid_id(&c.id) {
                return Err(Error::Invalid(format!(
                    "head office sent a bad customer id: {:?}",
                    c.id
                )));
            }
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM products", [])?;
        {
            let mut ins =
                tx.prepare("INSERT INTO products (sku, name, price_cents) VALUES (?1, ?2, ?3)")?;
            for p in &prices.products {
                ins.execute(params![p.sku, p.name, p.price_cents])?;
            }
        }
        tx.execute("DELETE FROM customers", [])?;
        {
            let mut ins =
                tx.prepare("INSERT INTO customers (id, name, points) VALUES (?1, ?2, ?3)")?;
            for c in customers {
                ins.execute(params![c.id, c.name, c.points])?;
            }
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('price_version', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [prices.version.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Stores a finished sale and its lines atomically and returns it with
    /// the id the database assigned.
    pub fn save_sale(&mut self, sale: &Sale) -> Result<Sale> {
        if sale.store_id != self.store_id {
            return Err(Error::Invalid(format!(
                "sale belongs to store {}, this is {}",
                sale.store_id, self.store_id
            )));
        }
        if sale.lines.is_empty() || !sale.is_consistent() {
            return Err(Error::Invalid(format!(
                "refusing an inconsistent sale: {sale:?}"
            )));
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO sales (created_at, price_version, customer_id, gross_cents,
                 discount_cents, points_redeemed, redemption_cents, total_cents,
                 cash_cents, card_cents, change_cents, points_earned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                sale.created_at,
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
        )?;
        let id = tx.last_insert_rowid();
        {
            let mut ins = tx.prepare(
                "INSERT INTO sale_lines (sale_id, line_no, sku, name, qty,
                     unit_price_cents, discount_cents)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (i, l) in sale.lines.iter().enumerate() {
                ins.execute(params![
                    id,
                    i as i64 + 1,
                    l.sku,
                    l.name,
                    l.qty,
                    l.unit_price_cents,
                    l.discount_cents
                ])?;
            }
        }
        tx.commit()?;
        let mut saved = sale.clone();
        saved.store_sale_id = id;
        Ok(saved)
    }

    pub fn sale(&self, id: i64) -> Result<Option<Sale>> {
        Ok(self.load_sales("id = ?1", &[&id as &dyn ToSql])?.pop())
    }

    /// Sales not yet accepted by head office, oldest first.
    pub fn pending(&self) -> Result<Vec<Sale>> {
        self.load_sales("synced_at IS NULL", &[])
    }

    /// Every sale this store ever made, oldest first.
    pub fn all_sales(&self) -> Result<Vec<Sale>> {
        self.load_sales("1 = 1", &[])
    }

    fn load_sales(&self, condition: &str, args: &[&dyn ToSql]) -> Result<Vec<Sale>> {
        let sql = format!("SELECT {SALE_COLUMNS} FROM sales WHERE {condition} ORDER BY id");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut sales = stmt
            .query_map(args, |r| sale_from_row(&self.store_id, r))?
            .collect::<rusqlite::Result<Vec<Sale>>>()?;
        let mut lines = self.conn.prepare(
            "SELECT sku, name, qty, unit_price_cents, discount_cents
             FROM sale_lines WHERE sale_id = ?1 ORDER BY line_no",
        )?;
        for sale in &mut sales {
            sale.lines = lines
                .query_map([sale.store_sale_id], |r| {
                    Ok(SaleLine {
                        sku: r.get(0)?,
                        name: r.get(1)?,
                        qty: r.get(2)?,
                        unit_price_cents: r.get(3)?,
                        discount_cents: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(sales)
    }

    /// Records that head office holds these sales, and stores the balances it
    /// reported, in one transaction so the local balance never counts a sale
    /// twice or not at all.
    pub fn mark_synced(
        &mut self,
        ids: &[i64],
        balances: &BTreeMap<String, i64>,
        now: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut mark =
                tx.prepare("UPDATE sales SET synced_at = ?2 WHERE id = ?1 AND synced_at IS NULL")?;
            for id in ids {
                mark.execute(params![id, now])?;
            }
            let mut bal = tx.prepare("UPDATE customers SET points = ?2 WHERE id = ?1")?;
            for (id, points) in balances {
                bal.execute(params![id, points])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Totals of this store's sales, for one UTC day (`YYYY-MM-DD`) or all time.
    pub fn cashup(&self, date: Option<&str>) -> Result<CashUp> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(gross_cents), 0), COALESCE(SUM(discount_cents), 0),
                    COALESCE(SUM(redemption_cents), 0), COALESCE(SUM(total_cents), 0),
                    COALESCE(SUM(cash_cents), 0), COALESCE(SUM(card_cents), 0),
                    COALESCE(SUM(points_earned), 0), COALESCE(SUM(points_redeemed), 0)
             FROM sales WHERE ?1 IS NULL OR date(created_at, 'unixepoch') = ?1",
            [date],
            |r| {
                Ok(CashUp {
                    sales: r.get(0)?,
                    gross_cents: r.get(1)?,
                    discount_cents: r.get(2)?,
                    redemption_cents: r.get(3)?,
                    total_cents: r.get(4)?,
                    cash_cents: r.get(5)?,
                    card_cents: r.get(6)?,
                    points_earned: r.get(7)?,
                    points_redeemed: r.get(8)?,
                })
            },
        )?)
    }
}

fn product_from_row(r: &Row<'_>) -> rusqlite::Result<Product> {
    Ok(Product {
        sku: r.get(0)?,
        name: r.get(1)?,
        price_cents: r.get(2)?,
    })
}

fn sale_from_row(store_id: &str, r: &Row<'_>) -> rusqlite::Result<Sale> {
    Ok(Sale {
        store_id: store_id.to_string(),
        store_sale_id: r.get(0)?,
        created_at: r.get(1)?,
        price_version: r.get(2)?,
        customer_id: r.get(3)?,
        lines: Vec::new(),
        gross_cents: r.get(4)?,
        discount_cents: r.get(5)?,
        points_redeemed: r.get(6)?,
        redemption_cents: r.get(7)?,
        total_cents: r.get(8)?,
        cash_cents: r.get(9)?,
        card_cents: r.get(10)?,
        change_cents: r.get(11)?,
        points_earned: r.get(12)?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use storesync_core::{Cart, Tender};

    /// A fresh directory under the system temp dir, unique per test.
    pub(crate) fn temp_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "storesync-register-{tag}-{}-{}-{}",
            std::process::id(),
            crate::now_unix(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn seeded(tag: &str) -> StoreDb {
        let mut db = StoreDb::open(&temp_dir(tag).join("store.db"), Some("S01")).unwrap();
        let prices = PriceList {
            version: 4,
            products: vec![
                Product {
                    sku: "P001".into(),
                    name: "Rice 5 lb".into(),
                    price_cents: 32_500,
                },
                Product {
                    sku: "P006".into(),
                    name: "Water refill 5 gal".into(),
                    price_cents: 7_500,
                },
            ],
        };
        let customers = [Customer {
            id: "C001".into(),
            name: "Demo Customer 001".into(),
            points: 500,
        }];
        db.apply_pull(&prices, &customers).unwrap();
        db
    }

    fn sell(db: &mut StoreDb, customer: Option<&str>, redeem: i64) -> Sale {
        let mut cart = Cart::default();
        cart.add(&db.product("P001").unwrap().unwrap(), 2).unwrap();
        if let Some(c) = customer {
            cart.set_customer(c);
            cart.redeem(redeem).unwrap();
        }
        let balance = customer.map(|c| db.customer(c).unwrap().unwrap().points);
        let due = cart.amount_due(balance);
        cart.pay(Tender::Cash, due).unwrap();
        let sale = cart
            .checkout(
                db.store_id(),
                1_700_000_000,
                db.price_version().unwrap(),
                balance,
            )
            .unwrap();
        db.save_sale(&sale).unwrap()
    }

    #[test]
    fn opens_in_wal_mode_and_remembers_its_store() {
        let dir = temp_dir("open");
        let path = dir.join("s.db");
        assert!(matches!(StoreDb::open(&path, None), Err(Error::Invalid(_))));
        drop(StoreDb::open(&path, Some("S01")).unwrap());
        let db = StoreDb::open(&path, None).unwrap();
        assert_eq!(db.store_id(), "S01");
        let mode: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let sync: i64 = db
            .conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sync, 2, "synchronous must be FULL");
        drop(db);
        assert!(matches!(
            StoreDb::open(&path, Some("S02")),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            StoreDb::open(&dir.join("t.db"), Some("bad id")),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn sale_round_trips_with_its_lines() {
        let mut db = seeded("roundtrip");
        assert_eq!(db.price_version().unwrap(), 4);
        let saved = sell(&mut db, Some("C001"), 0);
        assert_eq!(saved.store_sale_id, 1);
        let loaded = db.sale(1).unwrap().unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(loaded.lines.len(), 1);
        assert_eq!(loaded.price_version, 4);
    }

    #[test]
    fn local_balance_counts_pending_sales_until_synced() {
        let mut db = seeded("balance");
        // 650.00 - 100 points = 550.00 paid -> 5 points earned.
        let sale = sell(&mut db, Some("C001"), 100);
        assert_eq!(sale.points_redeemed, 100);
        assert_eq!(sale.points_earned, 5);
        assert_eq!(db.customer("C001").unwrap().unwrap().points, 405);
        assert_eq!(db.pending().unwrap().len(), 1);

        // Head office applied the sale and reports the new balance.
        let balances = BTreeMap::from([("C001".to_string(), 405)]);
        db.mark_synced(&[sale.store_sale_id], &balances, 1_700_000_100)
            .unwrap();
        assert!(db.pending().unwrap().is_empty());
        assert_eq!(db.customer("C001").unwrap().unwrap().points, 405);
    }

    #[test]
    fn cashup_sums_every_sale_and_filters_by_day() {
        let mut db = seeded("cashup");
        let a = sell(&mut db, None, 0);
        let b = sell(&mut db, Some("C001"), 50);
        let totals = db.cashup(None).unwrap();
        assert_eq!(totals, CashUp::from_sales([&a, &b]));
        assert!(totals.is_balanced());
        assert_eq!(db.cashup(Some("2023-11-14")).unwrap().sales, 2);
        assert_eq!(db.cashup(Some("2023-11-15")).unwrap(), CashUp::default());
    }

    #[test]
    fn refuses_sales_of_other_stores_and_bad_arithmetic() {
        let mut db = seeded("refuse");
        let mut sale = sell(&mut db, None, 0);
        sale.store_id = "S02".into();
        assert!(matches!(db.save_sale(&sale), Err(Error::Invalid(_))));
        sale.store_id = "S01".into();
        sale.total_cents += 1;
        assert!(matches!(db.save_sale(&sale), Err(Error::Invalid(_))));
        assert_eq!(db.all_sales().unwrap().len(), 1);
    }
}
