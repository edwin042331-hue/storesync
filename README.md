# storesync

A working baseline (v0) for a point-of-sale chain: registers that keep
selling without a network, and a head office that collects every sale,
keeps loyalty balances and reports chain totals that reconcile to the cent.

**All data in this repository is made up.** Store ids, products, prices and
customers ("Demo Customer 001") are invented for the demo. Amounts are in
Dominican pesos (RD$) only to make the numbers concrete.

## Quick start

Needs Rust stable (and a C compiler, used to build the bundled SQLite).

```sh
cargo test --workspace     # unit tests + end-to-end test
scripts/demo.sh            # full flow, then serves the report
```

The demo starts head office on `http://127.0.0.1:8080` (set `PORT=` to
change it), runs two stores through pull, sell, sync and a full resend,
checks that head office equals the sum of the store cash-ups, and prints
the report URL: <http://127.0.0.1:8080/report>. Use `--no-wait` to stop
when it is done. Databases, receipts and the log go to `demo-data/`.

By hand:

```sh
cargo build
target/debug/headoffice --db hq.db --seed seed &
target/debug/register --db s01.db --store S01 pull
target/debug/register --db s01.db sell        # type 'help'
target/debug/register --db s01.db sync
target/debug/register --db s01.db cashup
```

## Commands

### `register`

```
register [--db PATH] [--store ID] [--server URL] <command>
```

| Command | What it does |
|---|---|
| `pull` | Downloads the price list and loyalty balances from head office, replacing the local copies. |
| `sell` | Reads commands from stdin, one per line (below). Prints a receipt per sale and writes it to `receipts/` next to the database. |
| `sync [--all]` | Sends pending sales to head office in batches and marks them synced. `--all` resends every sale (head office ignores the ones it has). |
| `cashup [--date YYYY-MM-DD\|today] [--json]` | Store totals: sales, gross, discounts, redemptions, total, cash, card, points. |
| `pending` | Lists sales not yet synced. |
| `receipt ID` | Prints a saved receipt again. |

`--db` defaults to `register.db`, `--server` to `http://127.0.0.1:8080`;
both can also come from `STORESYNC_DB`, `STORESYNC_STORE` and
`STORESYNC_SERVER`. A new database needs `--store`; after that it remembers
its store and refuses to be opened as another one.

`sell` commands:

| Command | Meaning |
|---|---|
| `add SKU [QTY]` | Add units; the same SKU again merges into one line. |
| `remove SKU` | Remove a line. |
| `disc SKU PCT` | Line discount, 0 to 100 percent. |
| `odisc AMOUNT` | Fixed discount on the order, in RD$. |
| `cust ID` | Attach a loyalty customer. |
| `redeem POINTS` | Redeem points (capped, see below). |
| `pay cash\|card AMOUNT` | Add a payment; several make a split payment. |
| `show` | Show the cart. |
| `done` | Check out, save, print the receipt. |
| `cancel` | Discard the cart. |

Amounts are written `700`, `700.5` or `1,250.00`. `#` starts a comment.
At a terminal, a mistake is reported and selling goes on. From a pipe or a
file, the first mistake stops the run with exit code 1 (sales already
finished stay saved), so a typo can never turn into a wrong sale.

### `headoffice`

```
headoffice [--db PATH] [--addr HOST:PORT] [--seed DIR] [--quiet]
```

Seeds an empty database from `seed/catalog.json` and `seed/customers.json`,
then serves:

| Route | Body / reply |
|---|---|
| `GET /prices` | Price list with its version. |
| `POST /prices` | `{"sku": "P001", "price_cents": 35000}`; a real change bumps the version. |
| `GET /customers` | Customers and their loyalty balances. |
| `POST /sales` | `{"store_id": "S01", "sales": [...]}` from one store; replies with accepted, duplicates and the balances of the customers involved. |
| `GET /report` | HTML: one row per store plus the chain total. `?date=YYYY-MM-DD` for one UTC day. |
| `GET /report.json` | The same as JSON. |
| `GET /health` | `ok`. |

Errors are JSON `{"error": "..."}` with 400 (unreadable body), 404 (unknown
SKU or customer), 409 (sale id reused with different contents) or 422
(breaks a rule).

## Architecture

```
crates/
  core/        pure domain logic, no I/O: money, cart, checkout, loyalty,
               cash-up, receipts, the JSON messages of the sync protocol
  register/    lib + bin: SQLite store file, sell session, HTTP client, CLI
  headoffice/  lib + bin: SQLite database, routes, tiny_http server, HTML report
seed/          made-up catalog and customers
scripts/demo.sh
```

- **core** has no files, network or clock. The register and head office
  call the same `Cart::checkout` and `Sale::is_consistent`, so the rules
  live in one place.
- **register** keeps one SQLite file per store in WAL mode with
  `synchronous = FULL`. A sale and its lines are written in one
  transaction. Sales are never edited; `synced_at` records when head office
  acknowledged them. The CLI is a thin layer over the library, and the
  `sell` language is a `Session` that tests drive line by line.
- **headoffice** serves requests one at a time on a single thread that owns
  the database connection, so batches never interleave. Each batch is one
  transaction: all of it is stored or none of it.
- **Sync** is plain HTTP/JSON. A sale is identified by
  `(store_id, store_sale_id)`. Head office stores new sales, counts exact
  repeats as duplicates without touching balances, and rejects a known id
  with different contents (for example a register database rebuilt from
  scratch) with 409 instead of silently dropping the new sale. The register
  marks a batch synced only after head office replied, so a crash in
  between just means a harmless resend.
- Head office never trusts a store's arithmetic: it re-checks every total,
  the payment split and the points earned before storing a sale. Both
  databases also carry `CHECK` constraints for the two balance equations.

## Money and loyalty rules

- Money is `i64` cents everywhere. No floats in storage, arithmetic or the
  wire format.
- `total = gross - discounts - redemption`, where discounts are the line
  discounts plus the order discount.
- A line discount is `gross_line * pct / 100` **rounded half-up** to the
  cent (`5.025 -> 5.03`). The order discount cannot exceed what is left
  after line discounts.
- Card payments cannot exceed the amount due. Change comes only from cash.
  `cash_kept + card = total` and `cash_kept = cash_tendered - change`.
- Loyalty: a customer earns **1 point per RD$100.00 paid** (the total,
  after discounts and redemption, rounded down). **1 redeemed point =
  RD$1.00.** A redemption is capped at the customer's known balance and at
  the whole pesos still due, so asking for too much never fails; the cart
  and the receipt show what was actually redeemed.
- The balance a register knows is head office's last figure plus the
  points earned and minus the points redeemed in its own unsynced sales.
  Head office applies `earned - redeemed` once per new sale.
- Cash-up totals: sales, gross, discounts, redemptions, total, cash, card,
  points earned and points redeemed. Every cash-up must balance:
  `gross - discounts - redemptions = total = cash + card`.

## Tests

```sh
cargo test --workspace
```

- **core**: money formatting and parsing, rounding, merging, discounts,
  split payments, loyalty caps, receipts, JSON round trip, and a
  deterministic generated-carts test (5,000 carts from a fixed seed) that
  checks every invariant above, including that one cent less is always
  refused and that card can never cover more than what is due.
- **register**: WAL and `synchronous = FULL` are really on, a database
  keeps its store, sales round-trip with their lines, pending sales move
  the local balance until synced, cash-up by day, and the `sell` language.
- **headoffice**: every route through `api::handle` without sockets:
  seeding, price versions, duplicates, conflicts with all-or-nothing
  batches, rule checks, unknown customers, reports and HTML escaping.
- **end to end** (`crates/register/tests/e2e.rs`): head office on a random
  port; two stores run the real `register` binary to pull (one before and
  one after a price change), sell scripted sales (line and order
  discounts, split payment, one redemption, a cancelled cart), and sync.
  Head office then restarts on the same database and both stores resend
  everything: 0 new sales. The report must equal the sum of both store
  cash-ups and the exact expected figures, and loyalty balances must be
  `seed + earned - redeemed`, counted once. A second test checks that a
  scripted typo stops the run and that a failed sync keeps sales pending.

CI runs `cargo fmt --check`, `clippy -D warnings`, the tests and the demo
on Linux and Windows.

## Known limitations (v0)

These are deliberate. v0 is the baseline the later milestones are measured
against.

- **No append-only event log.** Sales are rows; there is no log of every
  cart event to replay or audit.
- **Sync is plain HTTP/JSON** with batch requests, not an own TCP sync
  protocol with sequence numbers and acknowledgements. No TLS and no
  authentication: run it on a trusted network only.
- **The core is pure functions, not a pure state machine.** The register's
  `Session` holds state and reads the database directly.
- **No deterministic simulator or oracle** that drives many stores through
  random schedules and compares the outcome with a model.
- **No fault proxy and no chaos tests** (dropped, delayed, duplicated or
  reordered messages; crashes between commit and acknowledgement).
- **Offline loyalty double-spend is not handled.** Two stores that are
  offline can both redeem the same points; head office applies both and the
  balance can go negative. There is no conflict detection or resolution.
- **No price-versioning rules.** Each sale records the price list version
  it used, but head office does not check it, and a register may sell on
  an old price list for as long as it does not pull.
- **SQLite at head office**, one request at a time. No PostgreSQL, no
  concurrency, no replication or backups.
- **Command-line register only**: no terminal UI, and receipts are plain
  text files, not PDF.
- Times are UTC; cash-ups by day use the UTC date.

## Roadmap

1. **Event log and state-machine core.** Every register action becomes an
   event in an append-only log; the core becomes a pure state machine
   (`state + event -> state`), and sales are derived from the log.
2. **Own sync protocol.** A small framed TCP protocol with per-store
   sequence numbers, acknowledgements and resumable transfer, replacing
   the HTTP batches.
3. **Deterministic simulator and oracle.** Many stores and a head office in
   one process on a seeded clock and scheduler, with an oracle that checks
   totals and balances after every step.
4. **Fault proxy and chaos tests.** A proxy that drops, delays, duplicates
   and reorders traffic, plus crash points around every commit, run in the
   simulator and against real processes.
5. **Loyalty and pricing correctness.** Detect and resolve offline
   double-spend of points (reservations or bounded offline credit), and
   rules for which price list version a sale may use.
6. **Production shape.** PostgreSQL at head office, a terminal UI for the
   register and PDF receipts.

## License

MIT. See [LICENSE](LICENSE).
