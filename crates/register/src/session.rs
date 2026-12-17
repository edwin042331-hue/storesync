//! The `sell` command language: one command per line, one cart at a time.
//!
//! ```text
//! add P001 2          two units of P001 (same SKU again merges the line)
//! remove P001         drop a line
//! disc P001 15        15% off that line (rounded half-up to the cent)
//! odisc 50            RD$50.00 off the whole order
//! cust C001           attach a loyalty customer
//! redeem 100          redeem up to 100 points (capped at balance and amount due)
//! pay card 500        card payment; may not exceed what is due
//! pay cash 1000       cash payment; change comes only from cash
//! show                print the cart
//! done                check out, save and print the receipt
//! cancel              discard the cart
//! ```

use storesync_core::{
    format_cents, parse_amount, Cart, Sale, SaleError, Tender, CENTS_PER_POINT_REDEEMED,
};

use crate::db::StoreDb;
use crate::error::{Error, Result};

pub const HELP: &str = "\
commands:
  add SKU [QTY]       add units (same SKU merges)
  remove SKU          remove a line
  disc SKU PCT        line discount, 0-100 %
  odisc AMOUNT        order discount in RD$
  cust ID             set the loyalty customer
  redeem POINTS       redeem points (1 point = RD$1.00)
  pay cash|card AMT   add a payment
  show                show the cart
  done                finish the sale and print the receipt
  cancel              discard the cart
  help                this text";

/// What a command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Nothing to show (blank line or comment).
    Nothing,
    /// Text for the cashier.
    Info(String),
    /// A sale was saved; print its receipt.
    Sold(Sale),
    /// The cart was discarded.
    Cancelled,
}

pub struct Session<'a> {
    db: &'a mut StoreDb,
    cart: Cart,
    clock: Box<dyn Fn() -> i64 + 'a>,
}

impl<'a> Session<'a> {
    pub fn new(db: &'a mut StoreDb) -> Self {
        Self::with_clock(db, crate::now_unix)
    }

    /// A session whose sales are stamped by `clock` (unix seconds).
    pub fn with_clock(db: &'a mut StoreDb, clock: impl Fn() -> i64 + 'a) -> Self {
        Session {
            db,
            cart: Cart::default(),
            clock: Box::new(clock),
        }
    }

    pub fn cart(&self) -> &Cart {
        &self.cart
    }

    /// Runs one command line.
    pub fn handle(&mut self, line: &str) -> Result<Reply> {
        let line = line.split('#').next().unwrap_or("");
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((&cmd, args)) = words.split_first() else {
            return Ok(Reply::Nothing);
        };
        match (cmd.to_ascii_lowercase().as_str(), args) {
            ("add", [sku]) => self.add(sku, "1"),
            ("add", [sku, qty]) => self.add(sku, qty),
            ("remove", [sku]) => {
                self.cart
                    .remove(&sku.to_ascii_uppercase())
                    .map_err(sale_err)?;
                Ok(Reply::Info(self.summary()?))
            }
            ("disc", [sku, pct]) => {
                let pct = pct
                    .trim_end_matches('%')
                    .parse()
                    .map_err(|_| invalid(format!("bad percent {pct:?}")))?;
                self.cart
                    .set_line_discount(&sku.to_ascii_uppercase(), pct)
                    .map_err(sale_err)?;
                Ok(Reply::Info(self.summary()?))
            }
            ("odisc", [amount]) => {
                let cents = amount_arg(amount)?;
                self.cart.set_order_discount(cents).map_err(sale_err)?;
                Ok(Reply::Info(self.summary()?))
            }
            ("cust", [id]) => {
                let id = id.to_ascii_uppercase();
                let c = self
                    .db
                    .customer(&id)?
                    .ok_or_else(|| invalid(format!("unknown customer {id} (run pull?)")))?;
                self.cart.set_customer(&c.id);
                Ok(Reply::Info(format!(
                    "customer {} {}: {} points",
                    c.id, c.name, c.points
                )))
            }
            ("redeem", [points]) => {
                let points: i64 = points
                    .parse()
                    .map_err(|_| invalid(format!("bad points {points:?}")))?;
                if self.cart.customer_id.is_none() && points > 0 {
                    return Err(sale_err(SaleError::NoCustomer));
                }
                self.cart.redeem(points).map_err(sale_err)?;
                Ok(Reply::Info(self.summary()?))
            }
            ("pay", [tender, amount]) => self.pay(tender, amount),
            ("show", []) => Ok(Reply::Info(self.summary()?)),
            ("done", []) => self.done(),
            ("cancel", []) => {
                self.cart = Cart::default();
                Ok(Reply::Cancelled)
            }
            ("help", _) => Ok(Reply::Info(HELP.to_string())),
            _ => Err(invalid(format!(
                "cannot understand {:?} (try help)",
                line.trim()
            ))),
        }
    }

    fn add(&mut self, sku: &str, qty: &str) -> Result<Reply> {
        let sku = sku.to_ascii_uppercase();
        let qty: i64 = qty
            .parse()
            .map_err(|_| invalid(format!("bad quantity {qty:?}")))?;
        let product = self
            .db
            .product(&sku)?
            .ok_or_else(|| invalid(format!("unknown SKU {sku} (run pull?)")))?;
        self.cart.add(&product, qty).map_err(sale_err)?;
        Ok(Reply::Info(self.summary()?))
    }

    fn pay(&mut self, tender: &str, amount: &str) -> Result<Reply> {
        let tender = Tender::parse(tender)
            .ok_or_else(|| invalid(format!("tender must be cash or card, got {tender:?}")))?;
        let cents = amount_arg(amount)?;
        if tender == Tender::Card {
            // Refuse now rather than at checkout, while the customer is still there.
            let due = self.cart.amount_due(self.balance()?);
            let card: i64 = self.card_paid() + cents;
            if card > due {
                return Err(sale_err(SaleError::CardExceedsDue { due, card }));
            }
        }
        self.cart.pay(tender, cents).map_err(sale_err)?;
        Ok(Reply::Info(self.summary()?))
    }

    fn done(&mut self) -> Result<Reply> {
        let balance = self.balance()?;
        let sale = self
            .cart
            .checkout(
                self.db.store_id(),
                (self.clock)(),
                self.db.price_version()?,
                balance,
            )
            .map_err(sale_err)?;
        let saved = self.db.save_sale(&sale)?;
        self.cart = Cart::default();
        Ok(Reply::Sold(saved))
    }

    fn balance(&self) -> Result<Option<i64>> {
        match &self.cart.customer_id {
            Some(id) => Ok(self.db.customer(id)?.map(|c| c.points)),
            None => Ok(None),
        }
    }

    fn card_paid(&self) -> i64 {
        self.cart
            .payments
            .iter()
            .filter(|(t, _)| *t == Tender::Card)
            .map(|(_, c)| c)
            .sum()
    }

    /// The cart as the cashier sees it.
    pub fn summary(&self) -> Result<String> {
        let c = &self.cart;
        if c.is_empty() {
            return Ok("cart is empty".to_string());
        }
        let mut out = String::new();
        for l in &c.lines {
            out.push_str(&format!(
                "{:<6} {:<24} {:>4} x {:>10} {:>12}\n",
                l.sku,
                l.name.chars().take(24).collect::<String>(),
                l.qty,
                format_cents(l.unit_price_cents),
                format_cents(l.gross_cents())
            ));
            if l.discount_pct > 0 {
                out.push_str(&format!(
                    "{:<46} {:>12}\n",
                    format!("       {}% off", l.discount_pct),
                    format!("-{}", format_cents(l.discount_cents()))
                ));
            }
        }
        if c.order_discount_cents > 0 {
            out.push_str(&format!(
                "{:<46} {:>12}\n",
                "order discount",
                format!("-{}", format_cents(c.order_discount_cents))
            ));
        }
        let balance = self.balance()?;
        let after = c.subtotal_after_discounts();
        let redeemed = c.redeemable_points(after, balance);
        if let Some(id) = &c.customer_id {
            out.push_str(&format!(
                "customer {id}: {} points known",
                balance.unwrap_or(0)
            ));
            if c.points_to_redeem > 0 {
                out.push_str(&format!(
                    ", redeeming {redeemed} of {} asked",
                    c.points_to_redeem
                ));
            }
            out.push('\n');
        }
        if redeemed > 0 {
            out.push_str(&format!(
                "{:<46} {:>12}\n",
                "points",
                format!("-{}", format_cents(redeemed * CENTS_PER_POINT_REDEEMED))
            ));
        }
        let due = c.amount_due(balance);
        let paid = c.paid_cents();
        out.push_str(&format!("{:<46} {:>12}\n", "DUE", format_cents(due)));
        if paid > 0 {
            out.push_str(&format!("{:<46} {:>12}\n", "paid", format_cents(paid)));
        }
        if paid < due {
            out.push_str(&format!(
                "{:<46} {:>12}",
                "remaining",
                format_cents(due - paid)
            ));
        } else {
            out.push_str(&format!(
                "{:<46} {:>12}",
                "change",
                format_cents(paid - due)
            ));
        }
        Ok(out)
    }
}

fn invalid(msg: String) -> Error {
    Error::Invalid(msg)
}

fn sale_err(e: SaleError) -> Error {
    Error::Invalid(e.to_string())
}

fn amount_arg(s: &str) -> Result<i64> {
    match parse_amount(s) {
        Some(c) if c >= 0 => Ok(c),
        _ => Err(invalid(format!("bad amount {s:?}: use 1250 or 1,250.00"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::seeded;

    fn run(session: &mut Session<'_>, script: &str) -> Vec<Reply> {
        script
            .lines()
            .map(|l| session.handle(l).unwrap_or_else(|e| panic!("{l}: {e}")))
            .collect()
    }

    #[test]
    fn scripted_sale_with_everything() {
        let mut db = seeded("session-all");
        let mut s = Session::with_clock(&mut db, || 1_700_000_000);
        let replies = run(
            &mut s,
            "# two rice, one with discount\n\
             add p001\n\
             add P001\n\
             add P006 3\n\
             disc P001 10\n\
             odisc 25\n\
             cust c001\n\
             redeem 100\n\
             pay card 500\n\
             pay cash 200\n\
             show\n\
             done",
        );
        assert_eq!(replies[0], Reply::Nothing);
        let Some(Reply::Sold(sale)) = replies.last() else {
            panic!("{replies:?}")
        };
        // 650.00 + 225.00 = 875.00; -65.00 line; -25.00 order; -100.00 points
        assert_eq!(sale.gross_cents, 87_500);
        assert_eq!(sale.discount_cents, 9_000);
        assert_eq!(sale.redemption_cents, 10_000);
        assert_eq!(sale.total_cents, 68_500);
        assert_eq!(sale.card_cents, 50_000);
        assert_eq!(sale.cash_cents, 18_500);
        assert_eq!(sale.change_cents, 1_500);
        assert_eq!(sale.points_earned, 6);
        assert_eq!(sale.customer_id.as_deref(), Some("C001"));
        assert_eq!(sale.lines[0].qty, 2);
        assert!(s.cart().is_empty());
        drop(s);
        assert_eq!(db.pending().unwrap(), vec![sale.clone()]);
        assert_eq!(db.customer("C001").unwrap().unwrap().points, 500 - 100 + 6);
    }

    #[test]
    fn errors_leave_the_cart_usable() {
        let mut db = seeded("session-errors");
        let mut s = Session::new(&mut db);
        for bad in [
            "add NOPE",
            "add P001 0",
            "add P001 x",
            "disc P001 10",
            "redeem 5",
            "cust C999",
            "pay cheque 10",
            "pay cash -5",
            "odisc 1.234",
            "frobnicate",
            "done",
        ] {
            assert!(s.handle(bad).is_err(), "{bad} should fail");
        }
        s.handle("add P006").unwrap();
        let err = s.handle("pay card 80").unwrap_err().to_string();
        assert!(err.contains("exceed"), "{err}");
        assert!(s
            .handle("done")
            .unwrap_err()
            .to_string()
            .contains("underpaid"));
        s.handle("pay card 75").unwrap();
        assert!(matches!(s.handle("done").unwrap(), Reply::Sold(_)));
        s.handle("add P006").unwrap();
        assert_eq!(s.handle("cancel").unwrap(), Reply::Cancelled);
        assert!(s.cart().is_empty());
    }

    #[test]
    fn summary_previews_the_capped_redemption() {
        let mut db = seeded("session-show");
        let mut s = Session::new(&mut db);
        run(&mut s, "add P006\ncust C001\nredeem 1000");
        let Reply::Info(text) = s.handle("show").unwrap() else {
            panic!()
        };
        assert!(text.contains("redeeming 75 of 1000 asked"), "{text}");
        assert!(text.contains("DUE"), "{text}");
        assert!(matches!(s.handle("done").unwrap(), Reply::Sold(sale) if sale.total_cents == 0));
    }
}
