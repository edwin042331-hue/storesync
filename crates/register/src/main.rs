//! `register`: the store's command line.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use storesync_core::{format_cents, receipt, CashUp};
use storesync_register::{now_unix, pull, sync, Client, Error, Reply, Session, StoreDb};

const USAGE: &str = "\
usage: register [--db PATH] [--store ID] [--server URL] <command>

commands:
  pull                 download prices and loyalty balances from head office
  sell                 sell from stdin (type 'help' inside for the commands)
  sync [--all]         send pending sales to head office (--all resends every sale)
  cashup [--date D] [--json]
                       store totals, all time or for one UTC day (YYYY-MM-DD or today)
  pending              list sales not yet synced
  receipt ID           print a saved receipt again

options (or env STORESYNC_DB, STORESYNC_STORE, STORESYNC_SERVER):
  --db PATH            store database file      [register.db]
  --store ID           store id, required when the database is new
  --server URL         head office root URL     [http://127.0.0.1:8080]";

struct Options {
    db: PathBuf,
    store: Option<String>,
    server: String,
    command: Vec<String>,
}

fn parse_args(args: Vec<String>) -> Result<Options, String> {
    let mut opts = Options {
        db: std::env::var("STORESYNC_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("register.db")),
        store: std::env::var("STORESYNC_STORE").ok(),
        server: std::env::var("STORESYNC_SERVER")
            .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string()),
        command: Vec::new(),
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--db" => opts.db = PathBuf::from(value_of(&mut it, "--db")?),
            "--store" => opts.store = Some(value_of(&mut it, "--store")?),
            "--server" => opts.server = value_of(&mut it, "--server")?,
            "-h" | "--help" => return Err(String::new()),
            _ => {
                opts.command.push(arg);
                opts.command.extend(it.by_ref());
                break;
            }
        }
    }
    if opts.command.is_empty() {
        return Err(String::new());
    }
    Ok(opts)
}

fn value_of(it: &mut impl Iterator<Item = String>, name: &str) -> Result<String, String> {
    it.next().ok_or(format!("{name} needs a value"))
}

fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1).collect()) {
        Ok(o) => o,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&opts) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(opts: &Options) -> Result<ExitCode, Error> {
    let mut db = StoreDb::open(&opts.db, opts.store.as_deref())?;
    let client = Client::new(&opts.server);
    let args: Vec<&str> = opts.command.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["pull"] => {
            let s = pull(&mut db, &client)?;
            println!(
                "store {}: price list v{} ({} products), {} customers",
                db.store_id(),
                s.price_version,
                s.products,
                s.customers
            );
        }
        ["sell"] => return sell(&mut db, &opts.db),
        ["sync"] | ["sync", "--all"] => {
            let all = args.len() == 2;
            let s = sync(&mut db, &client, all, now_unix())?;
            println!(
                "store {}: sent {}, new at head office {}, already there {}",
                db.store_id(),
                s.sent,
                s.accepted,
                s.duplicates
            );
        }
        ["cashup", rest @ ..] => cashup(&db, rest)?,
        ["pending"] => {
            let sales = db.pending()?;
            for s in &sales {
                println!(
                    "#{:<6} {}  {:>12}  {}",
                    s.store_sale_id,
                    storesync_core::time::format_utc(s.created_at),
                    format_cents(s.total_cents),
                    s.customer_id.as_deref().unwrap_or("-")
                );
            }
            let total: i64 = sales.iter().map(|s| s.total_cents).sum();
            println!(
                "store {}: {} pending sales, RD$ {}",
                db.store_id(),
                sales.len(),
                format_cents(total)
            );
        }
        ["receipt", id] => {
            let id: i64 = id
                .parse()
                .map_err(|_| Error::Invalid(format!("bad sale id {id:?}")))?;
            let sale = db
                .sale(id)?
                .ok_or_else(|| Error::Invalid(format!("no sale #{id}")))?;
            print!("{}", receipt::render(&sale));
        }
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cashup(db: &StoreDb, args: &[&str]) -> Result<(), Error> {
    let mut date = None;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--json" => json = true,
            "--date" => {
                let d = it
                    .next()
                    .ok_or_else(|| Error::Invalid("--date needs a value".into()))?;
                date = Some(if *d == "today" {
                    storesync_core::time::date_key(now_unix())
                } else if is_date(d) {
                    d.to_string()
                } else {
                    return Err(Error::Invalid(format!("bad date {d:?}: use YYYY-MM-DD")));
                });
            }
            other => return Err(Error::Invalid(format!("unknown cashup option {other:?}"))),
        }
    }
    let totals = db.cashup(date.as_deref())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&totals).expect("cash-up serializes")
        );
    } else {
        print_cashup(db.store_id(), date.as_deref(), &totals);
    }
    Ok(())
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

fn print_cashup(store: &str, date: Option<&str>, t: &CashUp) {
    println!("CASH-UP store {store} ({})", date.unwrap_or("all days"));
    let rows = [
        ("sales", t.sales.to_string()),
        ("gross", format_cents(t.gross_cents)),
        ("discounts", format_cents(t.discount_cents)),
        ("redemptions", format_cents(t.redemption_cents)),
        ("total", format_cents(t.total_cents)),
        ("cash", format_cents(t.cash_cents)),
        ("card", format_cents(t.card_cents)),
        ("points earned", t.points_earned.to_string()),
        ("points redeemed", t.points_redeemed.to_string()),
    ];
    for (k, v) in rows {
        println!("  {k:<16} {v:>14}");
    }
    if !t.is_balanced() {
        println!("  WARNING: totals do not balance");
    }
}

/// Reads commands from stdin until EOF. Interactive (a terminal): errors are
/// reported and selling goes on. Scripted (a pipe or file): the first error
/// stops the run with exit code 1, so a typo can never turn into a wrong
/// sale; sales already finished stay saved.
fn sell(db: &mut StoreDb, db_path: &Path) -> Result<ExitCode, Error> {
    let interactive = io::stdin().is_terminal();
    if db.products()?.is_empty() {
        return Err(Error::Invalid(
            "no price list yet: run `register pull` first".into(),
        ));
    }
    let receipts = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("receipts");
    let store = db.store_id().to_string();
    let mut session = Session::new(db);
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    if interactive {
        writeln!(
            out,
            "store {store}: type 'help' for commands, Ctrl-D to quit"
        )?;
    }
    let mut lines = stdin.lock().lines();
    let mut line_no = 0;
    loop {
        if interactive {
            write!(out, "> ")?;
            out.flush()?;
        }
        let Some(line) = lines.next() else { break };
        let line = line?;
        line_no += 1;
        match session.handle(&line) {
            Ok(Reply::Nothing) => {}
            Ok(Reply::Info(text)) => {
                if interactive {
                    writeln!(out, "{text}")?;
                }
            }
            Ok(Reply::Cancelled) => writeln!(out, "sale cancelled")?,
            Ok(Reply::Sold(sale)) => {
                let text = receipt::render(&sale);
                std::fs::create_dir_all(&receipts)?;
                let file =
                    receipts.join(format!("{}-{:06}.txt", sale.store_id, sale.store_sale_id));
                std::fs::write(&file, &text)?;
                writeln!(out, "{text}")?;
            }
            Err(e) => {
                eprintln!("line {line_no}: error: {e}");
                if !interactive {
                    if !session.cart().is_empty() {
                        eprintln!("open sale discarded");
                    }
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
    }
    if !session.cart().is_empty() {
        eprintln!("input ended with an unfinished sale; it was not saved");
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}
