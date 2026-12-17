//! Route-level tests: requests go straight to `api::handle`, no sockets.

use std::path::PathBuf;

use storesync_core::{
    Cart, ChainReport, Customer, PriceList, Product, Sale, SalesBatch, SyncReply, Tender,
};

use crate::api::{handle, Response};
use crate::store::HeadOffice;

fn temp_db(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "storesync-hq-{tag}-{}-{}-{}",
        std::process::id(),
        crate::now_unix(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("hq.db")
}

fn seeded(tag: &str) -> HeadOffice {
    let mut hq = HeadOffice::open(&temp_db(tag)).unwrap();
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../seed");
    assert!(hq.seed_from_dir(&seed).unwrap());
    assert!(
        !hq.seed_from_dir(&seed).unwrap(),
        "seeding twice must do nothing"
    );
    hq
}

fn call(hq: &mut HeadOffice, method: &str, url: &str, body: &str) -> Response {
    handle(hq, method, url, body.as_bytes(), 1_700_000_000)
}

fn ok_json<T: serde::de::DeserializeOwned>(r: Response) -> T {
    assert_eq!(r.status, 200, "{}", r.body);
    serde_json::from_str(&r.body).unwrap()
}

fn product(hq: &mut HeadOffice, sku: &str) -> Product {
    let prices: PriceList = ok_json(call(hq, "GET", "/prices", ""));
    prices.products.into_iter().find(|p| p.sku == sku).unwrap()
}

/// One unit of `sku`, paid cash, optionally for a customer redeeming points.
fn sale(hq: &mut HeadOffice, store: &str, id: i64, sku: &str, cust: Option<(&str, i64)>) -> Sale {
    let mut cart = Cart::default();
    cart.add(&product(hq, sku), 1).unwrap();
    let mut balance = None;
    if let Some((c, redeem)) = cust {
        cart.set_customer(c);
        cart.redeem(redeem).unwrap();
        balance = Some(10_000);
    }
    cart.pay(Tender::Cash, cart.amount_due(balance)).unwrap();
    let mut s = cart.checkout(store, 1_700_000_000, 1, balance).unwrap();
    s.store_sale_id = id;
    s
}

fn post_sales(hq: &mut HeadOffice, store: &str, sales: Vec<Sale>) -> Response {
    let body = serde_json::to_string(&SalesBatch {
        store_id: store.into(),
        sales,
    })
    .unwrap();
    call(hq, "POST", "/sales", &body)
}

fn points(hq: &mut HeadOffice, id: &str) -> i64 {
    let customers: Vec<Customer> = ok_json(call(hq, "GET", "/customers", ""));
    customers.into_iter().find(|c| c.id == id).unwrap().points
}

#[test]
fn serves_the_seed() {
    let mut hq = seeded("seed");
    let prices: PriceList = ok_json(call(&mut hq, "GET", "/prices", ""));
    assert_eq!(prices.version, 1);
    assert_eq!(prices.products.len(), 12);
    assert_eq!(points(&mut hq, "C003"), 1_200);
    assert_eq!(call(&mut hq, "GET", "/health", "").status, 200);
}

#[test]
fn price_change_bumps_the_version_only_when_it_changes() {
    let mut hq = seeded("price");
    let body = r#"{"sku":"P001","price_cents":35000}"#;
    let list: PriceList = ok_json(call(&mut hq, "POST", "/prices", body));
    assert_eq!(list.version, 2);
    assert_eq!(product(&mut hq, "P001").price_cents, 35_000);
    let again: PriceList = ok_json(call(&mut hq, "POST", "/prices", body));
    assert_eq!(again.version, 2);

    let r = call(
        &mut hq,
        "POST",
        "/prices",
        r#"{"sku":"NOPE","price_cents":1}"#,
    );
    assert_eq!(r.status, 404);
    let r = call(
        &mut hq,
        "POST",
        "/prices",
        r#"{"sku":"P001","price_cents":-1}"#,
    );
    assert_eq!(r.status, 422);
    let r = call(&mut hq, "POST", "/prices", r#"{"sku":"P001"}"#);
    assert_eq!(r.status, 400);
}

#[test]
fn sales_are_stored_once_and_move_points() {
    let mut hq = seeded("sales");
    // H003 = 1,250.00; C001 redeems 100 -> pays 1,150.00 -> earns 11.
    let a = sale(&mut hq, "S01", 1, "H003", Some(("C001", 100)));
    let b = sale(&mut hq, "S01", 2, "P006", None);
    let reply: SyncReply = ok_json(post_sales(&mut hq, "S01", vec![a.clone(), b.clone()]));
    assert_eq!((reply.accepted, reply.duplicates), (2, 0));
    assert_eq!(reply.balances.get("C001"), Some(&(500 - 100 + 11)));
    assert_eq!(points(&mut hq, "C001"), 411);

    // Resending changes nothing.
    let reply: SyncReply = ok_json(post_sales(&mut hq, "S01", vec![a.clone(), b]));
    assert_eq!((reply.accepted, reply.duplicates), (0, 2));
    assert_eq!(points(&mut hq, "C001"), 411);

    // The same id in another store is a different sale.
    let mut other = a.clone();
    other.store_id = "S02".into();
    let reply: SyncReply = ok_json(post_sales(&mut hq, "S02", vec![other]));
    assert_eq!(reply.accepted, 1);
    assert_eq!(hq.sale_count("S01").unwrap(), 2);
    assert_eq!(hq.sale_count("S02").unwrap(), 1);
}

#[test]
fn a_reused_id_with_other_contents_is_a_conflict_and_rejects_the_batch() {
    let mut hq = seeded("conflict");
    let a = sale(&mut hq, "S01", 1, "H003", None);
    ok_json::<SyncReply>(post_sales(&mut hq, "S01", vec![a]));
    let fresh = sale(&mut hq, "S01", 2, "P001", Some(("C002", 0)));
    let reused = sale(&mut hq, "S01", 1, "P006", None);
    let r = post_sales(&mut hq, "S01", vec![fresh, reused]);
    assert_eq!(r.status, 409, "{}", r.body);
    // All or nothing: sale 2 was not kept either.
    assert_eq!(hq.sale_count("S01").unwrap(), 1);
    assert_eq!(points(&mut hq, "C002"), 0);
}

#[test]
fn rejects_sales_that_break_the_rules() {
    let mut hq = seeded("rules");
    let good = sale(&mut hq, "S01", 1, "H003", Some(("C001", 0)));

    let mut wrong_store = good.clone();
    wrong_store.store_id = "S02".into();
    let mut bad_math = good.clone();
    bad_math.total_cents -= 1;
    let mut greedy = good.clone();
    greedy.points_earned += 1;
    let mut no_lines = good.clone();
    no_lines.lines.clear();
    let mut zero_id = good.clone();
    zero_id.store_sale_id = 0;
    for (name, s) in [
        ("wrong store", wrong_store),
        ("bad math", bad_math),
        ("too many points", greedy),
        ("no lines", no_lines),
        ("zero id", zero_id),
    ] {
        let r = post_sales(&mut hq, "S01", vec![s]);
        assert_eq!(r.status, 422, "{name}: {}", r.body);
    }
    let mut stranger = good.clone();
    stranger.customer_id = Some("C999".into());
    assert_eq!(post_sales(&mut hq, "S01", vec![stranger]).status, 404);
    assert_eq!(call(&mut hq, "POST", "/sales", "{").status, 400);
    assert_eq!(hq.sale_count("S01").unwrap(), 0);
}

#[test]
fn report_totals_per_store_and_chain() {
    let mut hq = seeded("report");
    let a = sale(&mut hq, "S01", 1, "H003", Some(("C001", 100)));
    let b = sale(&mut hq, "S02", 1, "P006", None);
    ok_json::<SyncReply>(post_sales(&mut hq, "S01", vec![a.clone()]));
    ok_json::<SyncReply>(post_sales(&mut hq, "S02", vec![b.clone()]));

    let report: ChainReport = ok_json(call(&mut hq, "GET", "/report.json", ""));
    assert_eq!(report.stores.len(), 2);
    assert_eq!(report.chain, storesync_core::CashUp::from_sales([&a, &b]));
    assert!(report.chain.is_balanced());

    let day: ChainReport = ok_json(call(&mut hq, "GET", "/report.json?date=2023-11-14", ""));
    assert_eq!(day.chain, report.chain);
    let other: ChainReport = ok_json(call(&mut hq, "GET", "/report.json?date=2023-11-15", ""));
    assert!(other.stores.is_empty());
    assert_eq!(
        call(&mut hq, "GET", "/report.json?date=yesterday", "").status,
        400
    );

    let page = call(&mut hq, "GET", "/report", "");
    assert_eq!(page.status, 200);
    assert!(page.content_type.starts_with("text/html"));
    assert!(page.body.contains("<th scope=\"row\">S02</th>"));
    assert!(page.body.contains("1,225.00"), "{}", page.body); // 1,150.00 + 75.00
}

#[test]
fn unknown_routes_and_methods() {
    let mut hq = seeded("routes");
    assert_eq!(call(&mut hq, "GET", "/nope", "").status, 404);
    assert_eq!(call(&mut hq, "DELETE", "/sales", "").status, 405);
    assert_eq!(call(&mut hq, "GET", "/sales", "").status, 405);
}
