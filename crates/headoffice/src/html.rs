//! The `/report` page: one row per store and the chain total.

use storesync_core::{format_cents, CashUp, ChainReport};

/// Escapes text for HTML element content and attribute values.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn cells(t: &CashUp) -> String {
    [
        t.sales.to_string(),
        format_cents(t.gross_cents),
        format_cents(t.discount_cents),
        format_cents(t.redemption_cents),
        format_cents(t.total_cents),
        format_cents(t.cash_cents),
        format_cents(t.card_cents),
        t.points_earned.to_string(),
        t.points_redeemed.to_string(),
    ]
    .iter()
    .map(|v| format!("<td>{v}</td>"))
    .collect()
}

pub fn report(r: &ChainReport) -> String {
    let scope = match &r.date {
        Some(d) => format!("UTC day {}", escape(d)),
        None => "all days".to_string(),
    };
    let mut rows = String::new();
    for s in &r.stores {
        rows.push_str(&format!(
            "<tr><th scope=\"row\">{}</th>{}</tr>\n",
            escape(&s.store_id),
            cells(&s.totals)
        ));
    }
    if r.stores.is_empty() {
        rows.push_str("<tr><td colspan=\"10\">No sales received yet.</td></tr>\n");
    }
    let warning = if r.chain.is_balanced() {
        ""
    } else {
        "<p class=\"warn\">Totals do not balance.</p>"
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>storesync report</title>
<style>
body {{ font-family: system-ui, sans-serif; margin: 2rem; color: #1d2230; }}
table {{ border-collapse: collapse; }}
th, td {{ padding: .4rem .8rem; border-bottom: 1px solid #d8dce6; }}
td {{ text-align: right; font-variant-numeric: tabular-nums; }}
thead th {{ text-align: right; font-weight: 600; }}
thead th:first-child, tbody th {{ text-align: left; }}
tfoot th, tfoot td {{ font-weight: 700; border-top: 2px solid #1d2230; }}
.note {{ color: #5b6375; font-size: .9rem; }}
.warn {{ color: #b00020; font-weight: 700; }}
</style>
</head>
<body>
<h1>storesync chain report</h1>
<p class="note">{scope}. Amounts in RD$. All data is made up.</p>
<table>
<thead><tr><th>Store</th><th>Sales</th><th>Gross</th><th>Discounts</th><th>Redemptions</th><th>Total</th><th>Cash</th><th>Card</th><th>Points earned</th><th>Points redeemed</th></tr></thead>
<tbody>
{rows}</tbody>
<tfoot><tr><th scope="row">Chain</th>{chain}</tr></tfoot>
</table>
{warning}
<p class="note">JSON: <a href="/report.json">/report.json</a></p>
</body>
</html>
"#,
        chain = cells(&r.chain),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use storesync_core::StoreTotals;

    #[test]
    fn escapes_store_ids() {
        let r = ChainReport {
            date: None,
            stores: vec![StoreTotals {
                store_id: "<script>".into(),
                totals: CashUp::default(),
            }],
            chain: CashUp::default(),
        };
        let page = report(&r);
        assert!(page.contains("&lt;script&gt;"));
        assert!(!page.contains("<script>"));
    }
}
