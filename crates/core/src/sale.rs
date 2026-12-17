//! Cart, checkout and the finished sale record.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::money::{format_cents, Cents};

/// Loyalty rule of the demo chain: a customer earns 1 point per RD$100.00 paid.
pub const CENTS_PER_POINT_EARNED: Cents = 10_000;
/// Each redeemed point takes RD$1.00 off the sale.
pub const CENTS_PER_POINT_REDEEMED: Cents = 100;
/// Largest quantity of one SKU in a cart.
pub const MAX_QTY: i64 = 10_000;

/// Ids for stores, SKUs and customers: 1 to 32 ASCII letters, digits, `-` or `_`.
pub fn is_valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Product {
    pub sku: String,
    pub name: String,
    pub price_cents: Cents,
}

/// The catalog as published by head office. `version` grows on every price change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceList {
    pub version: i64,
    pub products: Vec<Product>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Customer {
    pub id: String,
    pub name: String,
    pub points: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tender {
    Cash,
    Card,
}

impl Tender {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "cash" => Some(Tender::Cash),
            "card" => Some(Tender::Card),
            _ => None,
        }
    }
}

/// A line in an open cart. The unit price is frozen when the item is added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CartLine {
    pub sku: String,
    pub name: String,
    pub qty: i64,
    pub unit_price_cents: Cents,
    /// Percent discount on this line, 0 to 100.
    pub discount_pct: i64,
}

impl CartLine {
    pub fn gross_cents(&self) -> Cents {
        self.unit_price_cents * self.qty
    }

    /// The line discount, rounded half-up to the cent.
    pub fn discount_cents(&self) -> Cents {
        (self.gross_cents() * self.discount_pct + 50) / 100
    }
}

/// A line of a finished sale, with the price the customer actually paid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaleLine {
    pub sku: String,
    pub name: String,
    pub qty: i64,
    pub unit_price_cents: Cents,
    pub discount_cents: Cents,
}

/// A finished sale, as stored by the register and sent to head office.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sale {
    pub store_id: String,
    /// Id assigned by the store database (0 until the sale is saved).
    pub store_sale_id: i64,
    /// Unix seconds.
    pub created_at: i64,
    /// Version of the price list the register had at checkout.
    pub price_version: i64,
    pub customer_id: Option<String>,
    pub lines: Vec<SaleLine>,
    pub gross_cents: Cents,
    /// Line discounts plus the order discount.
    pub discount_cents: Cents,
    pub points_redeemed: i64,
    pub redemption_cents: Cents,
    /// What the customer paid: gross - discounts - redemption.
    pub total_cents: Cents,
    /// Cash kept by the store (cash tendered minus change).
    pub cash_cents: Cents,
    pub card_cents: Cents,
    pub change_cents: Cents,
    pub points_earned: i64,
}

impl Sale {
    /// Checks the arithmetic that every stored sale must satisfy.
    pub fn is_consistent(&self) -> bool {
        let amounts = [
            self.gross_cents,
            self.discount_cents,
            self.redemption_cents,
            self.total_cents,
            self.cash_cents,
            self.card_cents,
            self.change_cents,
            self.points_redeemed,
            self.points_earned,
        ];
        amounts.iter().all(|v| *v >= 0)
            && self.gross_cents - self.discount_cents - self.redemption_cents == self.total_cents
            && self.cash_cents + self.card_cents == self.total_cents
            && self.redemption_cents == self.points_redeemed * CENTS_PER_POINT_REDEEMED
            && (self.lines.is_empty() || self.lines_match_header())
    }

    fn lines_match_header(&self) -> bool {
        let gross: Cents = self.lines.iter().map(|l| l.unit_price_cents * l.qty).sum();
        let line_discounts: Cents = self.lines.iter().map(|l| l.discount_cents).sum();
        gross == self.gross_cents && line_discounts <= self.discount_cents
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaleError {
    EmptyCart,
    BadQuantity(i64),
    NotInCart(String),
    BadDiscount(i64),
    BadAmount,
    DiscountExceedsTotal { discount: Cents, available: Cents },
    NoCustomer,
    CardExceedsDue { due: Cents, card: Cents },
    Underpaid { due: Cents, paid: Cents },
}

impl fmt::Display for SaleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaleError::EmptyCart => write!(f, "the cart is empty"),
            SaleError::BadQuantity(q) => {
                write!(f, "quantity must be between 1 and {MAX_QTY}, got {q}")
            }
            SaleError::NotInCart(sku) => write!(f, "{sku} is not in the cart"),
            SaleError::BadDiscount(p) => write!(f, "discount must be 0 to 100 percent, got {p}"),
            SaleError::BadAmount => write!(f, "amount must be positive"),
            SaleError::DiscountExceedsTotal {
                discount,
                available,
            } => write!(
                f,
                "order discount {} is larger than the total {}",
                format_cents(*discount),
                format_cents(*available)
            ),
            SaleError::NoCustomer => write!(f, "set a customer before redeeming points"),
            SaleError::CardExceedsDue { due, card } => write!(
                f,
                "card payments {} exceed the amount due {}",
                format_cents(*card),
                format_cents(*due)
            ),
            SaleError::Underpaid { due, paid } => write!(
                f,
                "underpaid: due {}, paid {}",
                format_cents(*due),
                format_cents(*paid)
            ),
        }
    }
}

impl std::error::Error for SaleError {}

/// An open sale at the register.
#[derive(Debug, Clone, Default)]
pub struct Cart {
    pub lines: Vec<CartLine>,
    pub order_discount_cents: Cents,
    pub customer_id: Option<String>,
    pub points_to_redeem: i64,
    pub payments: Vec<(Tender, Cents)>,
}

impl Cart {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Adds units of a product, merging with an existing line for the same SKU.
    pub fn add(&mut self, product: &Product, qty: i64) -> Result<(), SaleError> {
        if !(1..=MAX_QTY).contains(&qty) {
            return Err(SaleError::BadQuantity(qty));
        }
        match self.lines.iter_mut().find(|l| l.sku == product.sku) {
            Some(line) => {
                let merged = line.qty + qty;
                if merged > MAX_QTY {
                    return Err(SaleError::BadQuantity(merged));
                }
                line.qty = merged;
            }
            None => self.lines.push(CartLine {
                sku: product.sku.clone(),
                name: product.name.clone(),
                qty,
                unit_price_cents: product.price_cents,
                discount_pct: 0,
            }),
        }
        Ok(())
    }

    pub fn remove(&mut self, sku: &str) -> Result<(), SaleError> {
        let before = self.lines.len();
        self.lines.retain(|l| l.sku != sku);
        if self.lines.len() == before {
            return Err(SaleError::NotInCart(sku.to_string()));
        }
        Ok(())
    }

    pub fn set_line_discount(&mut self, sku: &str, pct: i64) -> Result<(), SaleError> {
        if !(0..=100).contains(&pct) {
            return Err(SaleError::BadDiscount(pct));
        }
        let line = self
            .lines
            .iter_mut()
            .find(|l| l.sku == sku)
            .ok_or_else(|| SaleError::NotInCart(sku.to_string()))?;
        line.discount_pct = pct;
        Ok(())
    }

    pub fn set_order_discount(&mut self, cents: Cents) -> Result<(), SaleError> {
        if cents < 0 {
            return Err(SaleError::BadAmount);
        }
        self.order_discount_cents = cents;
        Ok(())
    }

    pub fn set_customer(&mut self, customer_id: &str) {
        self.customer_id = Some(customer_id.to_string());
    }

    /// Asks to redeem up to `points`. At checkout the request is capped at the
    /// customer's known balance and at the amount due, so it never fails for
    /// asking too much.
    pub fn redeem(&mut self, points: i64) -> Result<(), SaleError> {
        if points < 0 {
            return Err(SaleError::BadAmount);
        }
        self.points_to_redeem = points;
        Ok(())
    }

    pub fn pay(&mut self, tender: Tender, cents: Cents) -> Result<(), SaleError> {
        if cents <= 0 {
            return Err(SaleError::BadAmount);
        }
        self.payments.push((tender, cents));
        Ok(())
    }

    pub fn gross_cents(&self) -> Cents {
        self.lines.iter().map(CartLine::gross_cents).sum()
    }

    pub fn line_discount_cents(&self) -> Cents {
        self.lines.iter().map(CartLine::discount_cents).sum()
    }

    /// What is due after line and order discounts, before loyalty points.
    pub fn subtotal_after_discounts(&self) -> Cents {
        self.gross_cents() - self.line_discount_cents() - self.order_discount_cents
    }

    pub fn paid_cents(&self) -> Cents {
        self.payments.iter().map(|(_, c)| c).sum()
    }

    /// Points that checkout will actually redeem: the request, capped at the
    /// known balance and at whole pesos of `due`. A negative or unknown
    /// balance redeems nothing.
    pub fn redeemable_points(&self, due: Cents, available_points: Option<i64>) -> i64 {
        if self.customer_id.is_none() {
            return 0;
        }
        let balance = available_points.unwrap_or(0).max(0);
        self.points_to_redeem
            .min(balance)
            .min(due.max(0) / CENTS_PER_POINT_REDEEMED)
    }

    /// The amount due once discounts and the capped redemption are applied.
    pub fn amount_due(&self, available_points: Option<i64>) -> Cents {
        let after = self.subtotal_after_discounts();
        after - self.redeemable_points(after, available_points) * CENTS_PER_POINT_REDEEMED
    }

    /// Validates the cart and produces the finished sale.
    ///
    /// `available_points` is the customer's balance as known by this register.
    pub fn checkout(
        &self,
        store_id: &str,
        created_at: i64,
        price_version: i64,
        available_points: Option<i64>,
    ) -> Result<Sale, SaleError> {
        if self.lines.is_empty() {
            return Err(SaleError::EmptyCart);
        }
        let gross = self.gross_cents();
        let line_discounts = self.line_discount_cents();
        let after_lines = gross - line_discounts;
        if self.order_discount_cents > after_lines {
            return Err(SaleError::DiscountExceedsTotal {
                discount: self.order_discount_cents,
                available: after_lines,
            });
        }
        let mut due = after_lines - self.order_discount_cents;

        if self.points_to_redeem > 0 && self.customer_id.is_none() {
            return Err(SaleError::NoCustomer);
        }
        let points_redeemed = self.redeemable_points(due, available_points);
        let redemption = points_redeemed * CENTS_PER_POINT_REDEEMED;
        due -= redemption;

        let total_for = |tender: Tender| -> Cents {
            self.payments
                .iter()
                .filter(|(t, _)| *t == tender)
                .map(|(_, c)| c)
                .sum()
        };
        let card = total_for(Tender::Card);
        let cash = total_for(Tender::Cash);
        if card > due {
            return Err(SaleError::CardExceedsDue { due, card });
        }
        let paid = card + cash;
        if paid < due {
            return Err(SaleError::Underpaid { due, paid });
        }
        // Card never exceeds what is due, so change always comes out of cash.
        let change = paid - due;
        let points_earned = if self.customer_id.is_some() {
            due / CENTS_PER_POINT_EARNED
        } else {
            0
        };

        Ok(Sale {
            store_id: store_id.to_string(),
            store_sale_id: 0,
            created_at,
            price_version,
            customer_id: self.customer_id.clone(),
            lines: self
                .lines
                .iter()
                .map(|l| SaleLine {
                    sku: l.sku.clone(),
                    name: l.name.clone(),
                    qty: l.qty,
                    unit_price_cents: l.unit_price_cents,
                    discount_cents: l.discount_cents(),
                })
                .collect(),
            gross_cents: gross,
            discount_cents: line_discounts + self.order_discount_cents,
            points_redeemed,
            redemption_cents: redemption,
            total_cents: due,
            cash_cents: cash - change,
            card_cents: card,
            change_cents: change,
            points_earned,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(sku: &str, price_cents: Cents) -> Product {
        Product {
            sku: sku.to_string(),
            name: format!("Item {sku}"),
            price_cents,
        }
    }

    #[test]
    fn cash_sale_gives_change() {
        let mut cart = Cart::default();
        cart.add(&product("P001", 32_500), 2).unwrap();
        cart.pay(Tender::Cash, 70_000).unwrap();
        let sale = cart.checkout("S01", 0, 1, None).unwrap();
        assert_eq!(sale.total_cents, 65_000);
        assert_eq!(sale.change_cents, 5_000);
        assert_eq!(sale.cash_cents, 65_000);
        assert_eq!(sale.points_earned, 0);
        assert!(sale.is_consistent());
    }

    #[test]
    fn adding_the_same_sku_merges_lines() {
        let mut cart = Cart::default();
        let p = product("P002", 8_500);
        cart.add(&p, 1).unwrap();
        cart.add(&p, 2).unwrap();
        assert_eq!(cart.lines.len(), 1);
        assert_eq!(cart.lines[0].qty, 3);
        assert_eq!(cart.gross_cents(), 25_500);
    }

    #[test]
    fn line_discount_rounds_half_up() {
        let mut cart = Cart::default();
        cart.add(&product("X", 3_333), 1).unwrap();
        cart.set_line_discount("X", 15).unwrap(); // 4.9995 -> 5.00
        assert_eq!(cart.line_discount_cents(), 500);
        cart.add(&product("Y", 1_005), 1).unwrap();
        cart.set_line_discount("Y", 50).unwrap(); // 5.025 -> 5.03
        assert_eq!(cart.line_discount_cents(), 500 + 503);
    }

    #[test]
    fn split_payment_card_then_cash() {
        let mut cart = Cart::default();
        cart.add(&product("H003", 125_000), 1).unwrap();
        cart.set_order_discount(5_000).unwrap();
        cart.pay(Tender::Card, 100_000).unwrap();
        cart.pay(Tender::Cash, 25_000).unwrap();
        let sale = cart.checkout("S01", 0, 1, None).unwrap();
        assert_eq!(sale.total_cents, 120_000);
        assert_eq!(sale.card_cents, 100_000);
        assert_eq!(sale.cash_cents, 20_000);
        assert_eq!(sale.change_cents, 5_000);
        assert!(sale.is_consistent());
    }

    #[test]
    fn rejects_underpayment_and_card_overpayment() {
        let mut cart = Cart::default();
        cart.add(&product("P006", 7_500), 1).unwrap();
        cart.pay(Tender::Card, 10_000).unwrap();
        assert_eq!(
            cart.checkout("S01", 0, 1, None),
            Err(SaleError::CardExceedsDue {
                due: 7_500,
                card: 10_000
            })
        );

        let mut cart = Cart::default();
        cart.add(&product("P006", 7_500), 1).unwrap();
        cart.pay(Tender::Cash, 5_000).unwrap();
        assert_eq!(
            cart.checkout("S01", 0, 1, None),
            Err(SaleError::Underpaid {
                due: 7_500,
                paid: 5_000
            })
        );
    }

    #[test]
    fn order_discount_cannot_exceed_the_total() {
        let mut cart = Cart::default();
        cart.add(&product("P002", 8_500), 1).unwrap();
        cart.set_order_discount(9_000).unwrap();
        assert!(matches!(
            cart.checkout("S01", 0, 1, None),
            Err(SaleError::DiscountExceedsTotal { .. })
        ));
    }

    #[test]
    fn loyalty_redemption_and_earning() {
        let mut cart = Cart::default();
        cart.add(&product("P004", 26_000), 1).unwrap();
        cart.set_customer("C001");
        cart.redeem(60).unwrap();
        cart.pay(Tender::Cash, 20_000).unwrap();
        let sale = cart.checkout("S01", 0, 1, Some(500)).unwrap();
        assert_eq!(sale.points_redeemed, 60);
        assert_eq!(sale.redemption_cents, 6_000);
        assert_eq!(sale.total_cents, 20_000);
        assert_eq!(sale.points_earned, 2);
        assert!(sale.is_consistent());

        // Asking for more than the balance redeems the whole balance.
        let mut big = Cart::default();
        big.add(&product("H003", 125_000), 1).unwrap();
        big.set_customer("C001");
        big.redeem(600).unwrap();
        big.pay(Tender::Cash, 75_000).unwrap();
        let sale = big.checkout("S01", 0, 1, Some(500)).unwrap();
        assert_eq!(sale.points_redeemed, 500);
        assert_eq!(sale.total_cents, 75_000);
        assert_eq!(sale.points_earned, 7);
        assert!(sale.is_consistent());

        let mut anonymous = Cart::default();
        anonymous.add(&product("P004", 26_000), 1).unwrap();
        anonymous.redeem(10).unwrap();
        assert_eq!(
            anonymous.checkout("S01", 0, 1, None),
            Err(SaleError::NoCustomer)
        );
    }

    #[test]
    fn redemption_is_capped_at_the_amount_due() {
        let mut cart = Cart::default();
        cart.add(&product("P006", 7_500), 1).unwrap();
        cart.set_customer("C003");
        cart.redeem(1_000).unwrap();
        let sale = cart.checkout("S01", 0, 1, Some(1_200)).unwrap();
        assert_eq!(sale.points_redeemed, 75);
        assert_eq!(sale.total_cents, 0);
        assert_eq!(sale.points_earned, 0);
        assert!(sale.is_consistent());
    }

    #[test]
    fn ids_are_short_and_plain() {
        for ok in ["S01", "P001", "store-2", "C_9"] {
            assert!(is_valid_id(ok), "{ok}");
        }
        for bad in ["", "a b", "x;y", "ñ", &"x".repeat(33)] {
            assert!(!is_valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn removing_a_line() {
        let mut cart = Cart::default();
        cart.add(&product("A", 100), 1).unwrap();
        cart.add(&product("B", 200), 1).unwrap();
        cart.remove("A").unwrap();
        assert_eq!(cart.gross_cents(), 200);
        assert_eq!(cart.remove("A"), Err(SaleError::NotInCart("A".into())));
        assert_eq!(
            cart.set_line_discount("A", 10),
            Err(SaleError::NotInCart("A".into()))
        );
        assert_eq!(
            cart.set_line_discount("B", 101),
            Err(SaleError::BadDiscount(101))
        );
    }

    #[test]
    fn quantity_limit_applies_after_merging() {
        let mut cart = Cart::default();
        let p = product("A", 100);
        cart.add(&p, MAX_QTY).unwrap();
        assert_eq!(cart.add(&p, 1), Err(SaleError::BadQuantity(MAX_QTY + 1)));
        assert_eq!(cart.add(&p, 0), Err(SaleError::BadQuantity(0)));
        assert_eq!(cart.lines[0].qty, MAX_QTY);
    }

    #[test]
    fn full_line_discount_and_empty_cart() {
        assert_eq!(
            Cart::default().checkout("S01", 0, 1, None),
            Err(SaleError::EmptyCart)
        );
        let mut cart = Cart::default();
        cart.add(&product("A", 999), 3).unwrap();
        cart.set_line_discount("A", 100).unwrap();
        let sale = cart.checkout("S01", 0, 1, None).unwrap();
        assert_eq!(sale.total_cents, 0);
        assert_eq!(sale.discount_cents, 2_997);
        assert!(sale.is_consistent());
    }

    /// Small deterministic generator (PCG-style LCG), so a failure always
    /// reproduces with the same seed.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: i64) -> i64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % bound.max(1) as u64) as i64
        }
    }

    #[test]
    fn invariants_hold_for_many_generated_carts() {
        let mut rng = Lcg(42);
        for case in 0..5_000 {
            let mut cart = Cart::default();
            for i in 0..1 + rng.below(5) {
                let p = product(&format!("S{}", rng.below(4 + i)), 1 + rng.below(200_000));
                cart.add(&p, 1 + rng.below(5)).unwrap();
                if rng.below(3) == 0 {
                    cart.set_line_discount(&p.sku, rng.below(101)).unwrap();
                }
            }
            if rng.below(4) == 0 {
                let victim = cart.lines[0].sku.clone();
                cart.remove(&victim).unwrap();
                if cart.is_empty() {
                    continue;
                }
            }
            let after_lines = cart.gross_cents() - cart.line_discount_cents();
            cart.set_order_discount(rng.below(after_lines + 1) / 4)
                .unwrap();

            // Balance can be anything, including less than what is asked.
            let balance = rng.below(5_000);
            let requested = rng.below(6_000);
            let customer = rng.below(3) != 0;
            if customer {
                cart.set_customer("C1");
                cart.redeem(requested).unwrap();
            }

            let due = cart.amount_due(Some(balance));
            let card = rng.below(due + 1);
            if card > 0 {
                cart.pay(Tender::Card, card).unwrap();
            }
            let cash = due - card + rng.below(10_000);
            if cash > 0 {
                cart.pay(Tender::Cash, cash).unwrap();
            }
            let sale = cart
                .checkout("S01", 0, 1, Some(balance))
                .unwrap_or_else(|e| panic!("case {case}: {e}"));

            assert!(sale.is_consistent(), "case {case}: {sale:?}");
            assert_eq!(sale.total_cents, due, "case {case}");
            // Every tendered peso is either kept or handed back as change.
            assert_eq!(
                sale.card_cents + sale.cash_cents + sale.change_cents,
                cart.paid_cents(),
                "case {case}"
            );
            // Change only comes out of cash; card never exceeds the total.
            assert!(sale.change_cents <= cash.max(0), "case {case}");
            assert!(sale.card_cents <= sale.total_cents, "case {case}");
            // Redemption is capped by the request, the balance and the amount due.
            assert!(sale.points_redeemed <= balance, "case {case}");
            if customer {
                assert!(sale.points_redeemed <= requested, "case {case}");
                assert_eq!(
                    sale.points_earned,
                    sale.total_cents / CENTS_PER_POINT_EARNED,
                    "case {case}"
                );
            } else {
                assert_eq!(sale.points_redeemed, 0);
                assert_eq!(sale.points_earned, 0);
            }
            assert!(sale.total_cents >= 0);

            // Paying one cent less than due must always be refused.
            if due > 0 {
                let mut short = cart.clone();
                short.payments.clear();
                if due > 1 {
                    short.pay(Tender::Cash, due - 1).unwrap();
                }
                assert!(matches!(
                    short.checkout("S01", 0, 1, Some(balance)),
                    Err(SaleError::Underpaid { .. })
                ));
                // And card cannot cover more than what is due.
                let mut over = cart.clone();
                over.payments.clear();
                over.pay(Tender::Card, due + 1).unwrap();
                assert!(matches!(
                    over.checkout("S01", 0, 1, Some(balance)),
                    Err(SaleError::CardExceedsDue { .. })
                ));
            }
        }
    }
}
