//! End to end: a head office on a random port, two stores driven through
//! the real `register` binary, sync, resend, restart, and reconciliation.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use storesync_core::{CashUp, ChainReport, Customer, PriceChange};
use storesync_headoffice::{HeadOffice, Server};
use storesync_register::Client;

/// A fresh directory per test (tests run in parallel in one process).
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "storesync-e2e-{tag}-{}-{}",
        std::process::id(),
        storesync_register::now_unix()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../seed")
}

fn start_hq(db: &Path) -> Server {
    let mut hq = HeadOffice::open(db).unwrap();
    hq.seed_from_dir(&seed_dir()).unwrap();
    Server::start(hq, "127.0.0.1:0", false).unwrap()
}

/// Runs `register --db <dir>/<store>.db --store <store> --server <url> <args>`.
fn register(dir: &Path, store: &str, url: &str, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_register"))
        .arg("--db")
        .arg(dir.join(format!("{store}.db")))
        .args(["--store", store, "--server", url])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn ok(out: Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "exit {:?}\nstdout:\n{stdout}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

fn cashup(dir: &Path, store: &str, url: &str) -> CashUp {
    let json = ok(register(dir, store, url, &["cashup", "--json"], ""));
    serde_json::from_str(&json).unwrap()
}

/// S01: line discount with cash change, split payment with an order
/// discount, and a loyalty redemption paid by card. Prices v1.
const S01_SALES: &str = "\
# 1: 2 x 325.00 + 260.00 = 910.00, -65.00 line discount -> 845.00; C002 earns 8
cust C002
add P001 2
add P004
disc P001 10
pay cash 1000
done
# 2: 1,250.00 + 4 x 95.00 = 1,630.00, -30.00 -> 1,600.00; card 1,000 + cash 700 (change 100)
add H003
add H004 4
odisc 30
pay card 1000
pay cash 700
done
# 3: 450.00 + 275.00 = 725.00, C001 redeems 200 -> 525.00 by card; earns 5
cust C001
add H001
add H006
redeem 200
pay card 525
done
";

/// S02 pulls after P001 went to 350.00 (prices v2).
const S02_SALES: &str = "\
# 1: 3 x 350.00 + 2 x 75.00 = 1,200.00, -75.00 -> 1,125.00; C003 earns 11
cust C003
add P001 3
add P006 2
disc P006 50%
pay card 500
pay cash 700
done
# 2: exact cash, no customer
add H002
add H005
pay cash 530
done
# a cancelled cart leaves no trace
add H003
cancel
# 3: 2 x 240.00 = 480.00; C002 earns 4
add P005 2
cust C002
pay cash 500
done
";

#[test]
fn two_stores_sell_sync_resend_and_reconcile() {
    let dir = temp_dir("two-stores");
    let hq_db = dir.join("headoffice.db");
    let hq = start_hq(&hq_db);
    let url = hq.url().to_string();
    let client = Client::new(&url);

    // S01 pulls the seed prices; then head office raises P001; S02 pulls v2.
    assert!(ok(register(&dir, "S01", &url, &["pull"], "")).contains("price list v1"));
    let list = client
        .change_price(&PriceChange {
            sku: "P001".into(),
            price_cents: 35_000,
        })
        .unwrap();
    assert_eq!(list.version, 2);
    assert!(ok(register(&dir, "S02", &url, &["pull"], "")).contains("price list v2"));

    // Sell. Receipts go to stdout and to receipts/ next to the database.
    let receipts = ok(register(&dir, "S01", &url, &["sell"], S01_SALES));
    assert_eq!(receipts.matches("TOTAL RD$").count(), 3, "{receipts}");
    assert!(receipts.contains("Points redeemed (200)"), "{receipts}");
    let receipts = ok(register(&dir, "S02", &url, &["sell"], S02_SALES));
    assert!(receipts.contains("sale cancelled"));
    assert!(
        receipts.contains("P001 3 x 350.00"),
        "S02 must sell at v2 prices"
    );
    assert!(dir.join("receipts").join("S02-000003.txt").exists());

    let s01 = cashup(&dir, "S01", &url);
    let s02 = cashup(&dir, "S02", &url);
    assert_eq!(
        s01,
        CashUp {
            sales: 3,
            gross_cents: 326_500,
            discount_cents: 9_500,
            redemption_cents: 20_000,
            total_cents: 297_000,
            cash_cents: 144_500,
            card_cents: 152_500,
            points_earned: 13,
            points_redeemed: 200,
        }
    );
    assert_eq!(
        s02,
        CashUp {
            sales: 3,
            gross_cents: 221_000,
            discount_cents: 7_500,
            redemption_cents: 0,
            total_cents: 213_500,
            cash_cents: 163_500,
            card_cents: 50_000,
            points_earned: 15,
            points_redeemed: 0,
        }
    );
    assert!(s01.is_balanced() && s02.is_balanced());

    // Nothing is at head office until the stores sync.
    assert_eq!(client.report().unwrap().chain, CashUp::default());
    assert!(ok(register(&dir, "S01", &url, &["pending"], "")).contains("3 pending sales"));

    assert!(ok(register(&dir, "S01", &url, &["sync"], ""))
        .contains("sent 3, new at head office 3, already there 0"));
    assert!(ok(register(&dir, "S02", &url, &["sync"], ""))
        .contains("sent 3, new at head office 3, already there 0"));
    assert!(ok(register(&dir, "S01", &url, &["pending"], "")).contains("0 pending sales"));
    assert!(ok(register(&dir, "S01", &url, &["sync"], "")).contains("sent 0"));

    // Head office restarts on the same database; everything is resent.
    drop(hq);
    let hq = start_hq(&hq_db);
    let url = hq.url().to_string();
    let client = Client::new(&url);
    for store in ["S01", "S02"] {
        let out = ok(register(&dir, store, &url, &["sync", "--all"], ""));
        assert!(
            out.contains("sent 3, new at head office 0, already there 3"),
            "{out}"
        );
    }

    // Head office report equals the sum of both store cash-ups.
    let report: ChainReport = client.report().unwrap();
    let mut expected = s01.clone();
    expected.merge(&s02);
    assert_eq!(report.chain, expected);
    assert_eq!(report.stores.len(), 2);
    assert_eq!(report.stores[0].store_id, "S01");
    assert_eq!(report.stores[0].totals, s01);
    assert_eq!(report.stores[1].totals, s02);
    assert_eq!(report.chain.total_cents, 510_500);
    assert!(report.chain.is_balanced());
    let html = client.get_text("/report").unwrap();
    assert!(html.contains("5,105.00"), "chain total missing from HTML");

    // Loyalty: seed balance + earned - redeemed, counted once despite the resend.
    let balances: Vec<(String, i64)> = client
        .customers()
        .unwrap()
        .into_iter()
        .map(|c: Customer| (c.id, c.points))
        .collect();
    assert_eq!(
        balances,
        vec![
            ("C001".to_string(), 500 - 200 + 5),
            ("C002".to_string(), 8 + 4),
            ("C003".to_string(), 1_200 + 11),
        ]
    );

    // After a pull, each register knows the chain-wide balances.
    ok(register(&dir, "S01", &url, &["pull"], ""));
    let shown = ok(register(
        &dir,
        "S01",
        &url,
        &["sell"],
        "cust C002\ncancel\n",
    ));
    assert!(shown.contains("sale cancelled"));
    let db = storesync_register::StoreDb::open(&dir.join("S01.db"), None).unwrap();
    assert_eq!(db.customer("C002").unwrap().unwrap().points, 12);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scripted_sell_stops_at_the_first_error() {
    let dir = temp_dir("strict");
    let hq = start_hq(&dir.join("headoffice.db"));
    let url = hq.url().to_string();
    ok(register(&dir, "S09", &url, &["pull"], ""));

    // The first sale completes; the typo stops the run before the second.
    let out = register(
        &dir,
        "S09",
        &url,
        &["sell"],
        "add P006\npay cash 75\ndone\nadd P006\ndisc P006 1O\npay cash 75\ndone\n",
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("line 5: error: bad percent"), "{stderr}");
    assert_eq!(cashup(&dir, "S09", &url).sales, 1);

    // An unfinished sale at end of input is not saved either.
    let out = register(&dir, "S09", &url, &["sell"], "add P006\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(cashup(&dir, "S09", &url).sales, 1);

    // A database remembers its store.
    let out = Command::new(env!("CARGO_BIN_EXE_register"))
        .arg("--db")
        .arg(dir.join("S09.db"))
        .args(["--store", "S10", "pending"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("belongs to store S09"));

    // Head office down: sync fails loudly and keeps the sale pending.
    drop(hq);
    let out = register(&dir, "S09", &url, &["sync"], "");
    assert!(!out.status.success());
    assert!(ok(register(&dir, "S09", &url, &["pending"], "")).contains("1 pending sales"));

    let _ = std::fs::remove_dir_all(&dir);
}
