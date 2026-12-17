//! `headoffice`: serves prices, loyalty balances, sale intake and reports.

use std::path::PathBuf;
use std::process::ExitCode;

use storesync_headoffice::{HeadOffice, Server};

const USAGE: &str = "\
usage: headoffice [--db PATH] [--addr HOST:PORT] [--seed DIR] [--quiet]

  --db PATH         head office database          [headoffice.db]
  --addr HOST:PORT  listen address (port 0 = any) [127.0.0.1:8080]
  --seed DIR        catalog.json and customers.json, loaded only
                    into an empty database        [seed]
  --quiet           do not log requests

routes: GET /prices, POST /prices, GET /customers, POST /sales,
        GET /report, GET /report.json, GET /health";

fn main() -> ExitCode {
    let mut db = PathBuf::from("headoffice.db");
    let mut addr = "127.0.0.1:8080".to_string();
    let mut seed = PathBuf::from("seed");
    let mut log = true;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" | "--addr" | "--seed" => {
                let Some(v) = args.next() else {
                    return usage(&format!("{arg} needs a value"));
                };
                match arg.as_str() {
                    "--db" => db = v.into(),
                    "--addr" => addr = v,
                    _ => seed = v.into(),
                }
            }
            "--quiet" => log = false,
            "-h" | "--help" => return usage(""),
            other => return usage(&format!("unknown argument {other:?}")),
        }
    }

    let mut hq = match HeadOffice::open(&db) {
        Ok(hq) => hq,
        Err(e) => return fail(&format!("{}: {e}", db.display())),
    };
    match hq.seed_from_dir(&seed) {
        Ok(true) => eprintln!("seeded {} from {}", db.display(), seed.display()),
        Ok(false) => {}
        Err(e) => return fail(&format!("seeding: {e}")),
    }
    let server = match Server::start(hq, &addr, log) {
        Ok(s) => s,
        Err(e) => return fail(&format!("cannot listen on {addr}: {e}")),
    };
    // The exact line scripts wait for.
    println!("headoffice listening on {}", server.url());
    println!("report: {}/report", server.url());
    server.wait();
    ExitCode::SUCCESS
}

fn usage(msg: &str) -> ExitCode {
    if !msg.is_empty() {
        eprintln!("error: {msg}");
    }
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("error: {msg}");
    ExitCode::FAILURE
}
