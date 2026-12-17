//! Plain-text receipts, 40 columns wide.

use crate::money::format_cents;
use crate::sale::Sale;
use crate::time::format_utc;

const WIDTH: usize = 40;

fn row(out: &mut String, left: &str, right: &str) {
    let pad = WIDTH
        .saturating_sub(left.chars().count() + right.chars().count())
        .max(1);
    out.push_str(left);
    out.push_str(&" ".repeat(pad));
    out.push_str(right);
    out.push('\n');
}

/// Renders the receipt the customer takes home.
pub fn render(sale: &Sale) -> String {
    let rule = "-".repeat(WIDTH);
    let mut out = String::new();
    row(
        &mut out,
        "STORESYNC DEMO CHAIN",
        &format!("Store {}", sale.store_id),
    );
    row(
        &mut out,
        &format!("Sale #{}", sale.store_sale_id),
        &format_utc(sale.created_at),
    );
    out.push_str(&rule);
    out.push('\n');
    for l in &sale.lines {
        let name: String = l.name.chars().take(WIDTH).collect();
        out.push_str(&name);
        out.push('\n');
        row(
            &mut out,
            &format!(
                "  {} {} x {}",
                l.sku,
                l.qty,
                format_cents(l.unit_price_cents)
            ),
            &format_cents(l.unit_price_cents * l.qty),
        );
        if l.discount_cents > 0 {
            row(
                &mut out,
                "  line discount",
                &format!("-{}", format_cents(l.discount_cents)),
            );
        }
    }
    out.push_str(&rule);
    out.push('\n');
    row(&mut out, "Gross", &format_cents(sale.gross_cents));
    if sale.discount_cents > 0 {
        row(
            &mut out,
            "Discounts",
            &format!("-{}", format_cents(sale.discount_cents)),
        );
    }
    if sale.points_redeemed > 0 {
        row(
            &mut out,
            &format!("Points redeemed ({})", sale.points_redeemed),
            &format!("-{}", format_cents(sale.redemption_cents)),
        );
    }
    row(&mut out, "TOTAL RD$", &format_cents(sale.total_cents));
    if sale.card_cents > 0 {
        row(&mut out, "Card", &format_cents(sale.card_cents));
    }
    if sale.cash_cents + sale.change_cents > 0 {
        row(
            &mut out,
            "Cash tendered",
            &format_cents(sale.cash_cents + sale.change_cents),
        );
        row(&mut out, "Change", &format_cents(sale.change_cents));
    }
    if let Some(c) = &sale.customer_id {
        out.push_str(&rule);
        out.push('\n');
        row(&mut out, "Customer", c);
        row(&mut out, "Points earned", &sale.points_earned.to_string());
    }
    out.push_str(&rule);
    out.push('\n');
    out.push_str("Demo data only. Thank you!\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sale::{Cart, Product, Tender};

    #[test]
    fn receipt_shows_every_amount() {
        let mut cart = Cart::default();
        let p = Product {
            sku: "P004".into(),
            name: "Ground coffee 1 lb".into(),
            price_cents: 26_000,
        };
        cart.add(&p, 2).unwrap();
        cart.set_line_discount("P004", 10).unwrap();
        cart.set_customer("C001");
        cart.redeem(80).unwrap();
        cart.pay(Tender::Card, 30_000).unwrap();
        cart.pay(Tender::Cash, 20_000).unwrap();
        let mut sale = cart.checkout("S01", 1_709_164_800, 1, Some(500)).unwrap();
        sale.store_sale_id = 7;
        let text = render(&sale);
        for needle in [
            "Store S01",
            "Sale #7",
            "2024-02-29 00:00 UTC",
            "P004 2 x 260.00",
            "-52.00",
            "Points redeemed (80)",
            "TOTAL RD$                         388.00",
            "Change",
            "Customer",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in\n{text}");
        }
        assert!(text.lines().all(|l| l.chars().count() <= WIDTH), "{text}");
    }
}
