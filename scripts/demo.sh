#!/usr/bin/env bash
# storesync v0 demo: head office + two stores, scripted sales, sync, resend,
# and a check that head office equals the sum of the store cash-ups.
# All data is made up.
#
# usage: scripts/demo.sh [--no-wait]
#   PORT=8080      head office port
#   DATA=demo-data where the databases, receipts and log go (wiped first)
#   --no-wait      stop head office at the end instead of serving the report
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="${PORT:-8080}"
DATA="${DATA:-demo-data}"
URL="http://127.0.0.1:$PORT"
WAIT=1
[[ "${1:-}" == "--no-wait" ]] && WAIT=0

step() { printf '\n== %s\n' "$*"; }

step "build"
cargo build --quiet --bins
BIN=target/debug

rm -rf "$DATA"
mkdir -p "$DATA"

step "head office on $URL"
"$BIN/headoffice" --db "$DATA/headoffice.db" --addr "127.0.0.1:$PORT" --seed seed \
    >"$DATA/headoffice.log" 2>&1 &
HQ_PID=$!
trap 'kill "$HQ_PID" 2>/dev/null || true' EXIT
for _ in $(seq 100); do
    curl -fsS "$URL/health" >/dev/null 2>&1 && break
    kill -0 "$HQ_PID" 2>/dev/null || break
    sleep 0.1
done
if ! curl -fsS "$URL/health" >/dev/null 2>&1; then
    echo "head office did not start (port $PORT busy? try PORT=8081):" >&2
    cat "$DATA/headoffice.log" >&2
    exit 1
fi

reg() {
    local store=$1
    shift
    "$BIN/register" --db "$DATA/$store.db" --store "$store" --server "$URL" "$@"
}

step "S01 pulls prices v1; head office raises P001 to 350.00; S02 pulls v2"
reg S01 pull
curl -fsS -X POST "$URL/prices" -H 'Content-Type: application/json' \
    -d '{"sku":"P001","price_cents":35000}' >/dev/null
reg S02 pull

step "S01 sells: line discount, split payment, loyalty redemption"
reg S01 sell <<'EOF'
cust C002
add P001 2
add P004
disc P001 10
pay cash 1000
done
add H003
add H004 4
odisc 30
pay card 1000
pay cash 700
done
cust C001
add H001
add H006
redeem 200
pay card 525
done
EOF

step "S02 sells at the new price"
reg S02 sell <<'EOF'
cust C003
add P001 3
add P006 2
disc P006 50
pay card 500
pay cash 700
done
add H002
add H005
pay cash 530
done
add P005 2
cust C002
pay cash 500
done
EOF

step "store cash-ups"
reg S01 cashup
reg S02 cashup

step "sync, then resend everything (head office must report 0 new)"
reg S01 sync
reg S02 sync
reg S01 sync --all
reg S02 sync --all

step "reconcile"
store_total() { reg "$1" cashup --json | grep -o '"total_cents": *[0-9]*' | grep -o '[0-9]*$'; }
chain_total=$(curl -fsS "$URL/report.json" | grep -o '"chain":{[^}]*}' |
    grep -o '"total_cents":[0-9]*' | grep -o '[0-9]*$')
s01=$(store_total S01)
s02=$(store_total S02)
if [[ $((s01 + s02)) -ne $chain_total ]]; then
    echo "MISMATCH: S01 $s01 + S02 $s02 != head office $chain_total (cents)" >&2
    exit 1
fi
echo "OK: head office total $chain_total = S01 $s01 + S02 $s02 (cents)"
echo "loyalty balances: $(curl -fsS "$URL/customers")"

echo
echo "report: $URL/report   (JSON: $URL/report.json)"
if [[ $WAIT == 1 ]]; then
    echo "head office keeps running; press Ctrl-C to stop."
    wait "$HQ_PID"
fi
