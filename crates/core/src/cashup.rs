//! Cash-up totals: a store's end of day, or the whole chain at head office.

use serde::{Deserialize, Serialize};

use crate::money::Cents;
use crate::sale::Sale;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashUp {
    pub sales: i64,
    pub gross_cents: Cents,
    pub discount_cents: Cents,
    pub redemption_cents: Cents,
    pub total_cents: Cents,
    pub cash_cents: Cents,
    pub card_cents: Cents,
    pub points_earned: i64,
    pub points_redeemed: i64,
}

impl CashUp {
    pub fn add(&mut self, s: &Sale) {
        self.sales += 1;
        self.gross_cents += s.gross_cents;
        self.discount_cents += s.discount_cents;
        self.redemption_cents += s.redemption_cents;
        self.total_cents += s.total_cents;
        self.cash_cents += s.cash_cents;
        self.card_cents += s.card_cents;
        self.points_earned += s.points_earned;
        self.points_redeemed += s.points_redeemed;
    }

    pub fn merge(&mut self, other: &CashUp) {
        self.sales += other.sales;
        self.gross_cents += other.gross_cents;
        self.discount_cents += other.discount_cents;
        self.redemption_cents += other.redemption_cents;
        self.total_cents += other.total_cents;
        self.cash_cents += other.cash_cents;
        self.card_cents += other.card_cents;
        self.points_earned += other.points_earned;
        self.points_redeemed += other.points_redeemed;
    }

    pub fn from_sales<'a, I: IntoIterator<Item = &'a Sale>>(sales: I) -> Self {
        let mut totals = CashUp::default();
        for s in sales {
            totals.add(s);
        }
        totals
    }

    /// Gross minus discounts and redemptions must equal what was paid,
    /// and cash plus card must equal it too.
    pub fn is_balanced(&self) -> bool {
        self.gross_cents - self.discount_cents - self.redemption_cents == self.total_cents
            && self.cash_cents + self.card_cents == self.total_cents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sale::{Cart, Product, Tender};

    fn sale(price: Cents, cash: Cents) -> Sale {
        let mut cart = Cart::default();
        let p = Product {
            sku: "P".into(),
            name: "P".into(),
            price_cents: price,
        };
        cart.add(&p, 1).unwrap();
        cart.pay(Tender::Cash, cash).unwrap();
        cart.checkout("S01", 0, 1, None).unwrap()
    }

    #[test]
    fn merge_equals_adding_everything() {
        let a = [sale(1_000, 1_000), sale(2_550, 3_000)];
        let b = [sale(9_999, 10_000)];
        let mut merged = CashUp::from_sales(&a);
        merged.merge(&CashUp::from_sales(&b));
        let all = CashUp::from_sales(a.iter().chain(b.iter()));
        assert_eq!(merged, all);
        assert_eq!(all.total_cents, 1_000 + 2_550 + 9_999);
        assert!(all.is_balanced());
    }
}
