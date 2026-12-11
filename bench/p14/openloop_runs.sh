#!/usr/bin/env bash
# Phase 1.4 P1-C: measure closed-loop capacity, then drive the server open-loop at 25/50/75/100/120 %
# of it with concurrency 1/8/32/64/128 (refs-only searches on the scale store, plus a 2 % PUT mix).
# The server runs with the default limits (--queue-depth 256, --deadline-ms 5000).
# Usage: openloop_runs.sh BIN STORE OUTDIR [DURATION_S]
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; ST=$2; OUT=$3; DUR=${4:-30}
mkdir -p "$OUT"
sha256sum "$BIN" > "$OUT/binary.sha256"
Q="$OUT/queries.txt"
python3 -I - "$Q" <<'EOF'
import sys
sys.path.insert(0, "bench/p12")
from http_search import gen_queries
out = []
for j, d in enumerate(["bench-data/source", "bench-data/trajectories", "bench-data/scale/swezero"]):
    out += [x["q"].replace("\n", " ") for x in gen_queries(d, 300, 7000 + j)]
open(sys.argv[1], "w").write("\n".join(q for q in out if q.strip()) + "\n")
EOF
PORT=7811
"$BIN" serve --store "$ST" --listen 127.0.0.1:$PORT --threads 8 > "$OUT/server.log" 2>&1 &
SRV=$!
trap 'kill $SRV 2>/dev/null || true' EXIT
until curl -sf http://127.0.0.1:$PORT/healthz > /dev/null; do sleep 0.2; done
# warm every partition once
python3 -I bench/p14/openloop.py --port $PORT --mode capacity --concurrency 8 --duration 10 --queries "$Q" --ns source,trajs,swezero --out "$OUT/warmup.json" > /dev/null
python3 -I bench/p14/openloop.py --port $PORT --mode capacity --concurrency 32 --duration "$DUR" --queries "$Q" --ns source,trajs,swezero --put-frac 0.02 --out "$OUT/capacity.json"
CAP=$(python3 -c "import json;print(json.load(open('$OUT/capacity.json'))['ok_per_s'])")
echo "capacity ok/s: $CAP"
for pct in 25 50 75 100 120; do
  for c in 1 8 32 64 128; do
    rate=$(python3 -c "print(round($CAP*$pct/100,1))")
    python3 -I bench/p14/openloop.py --port $PORT --mode open --rate "$rate" --concurrency $c --duration "$DUR" --queries "$Q" --ns source,trajs,swezero --put-frac 0.02 --seed $((pct * 1000 + c)) --out "$OUT/open-p$pct-c$c.json" | cut -c1-400
  done
done
# recovery: after an overload burst at 200 %, does a 50 % load see normal latency again?
python3 -I bench/p14/openloop.py --port $PORT --mode open --rate "$(python3 -c "print(round($CAP*2,1))")" --concurrency 128 --duration "$DUR" --queries "$Q" --ns source,trajs,swezero --put-frac 0.02 --seed 99 --out "$OUT/overload-200.json" | cut -c1-400
python3 -I bench/p14/openloop.py --port $PORT --mode open --rate "$(python3 -c "print(round($CAP*0.5,1))")" --concurrency 32 --duration "$DUR" --queries "$Q" --ns source,trajs,swezero --put-frac 0.02 --seed 98 --out "$OUT/recovery-50.json" | cut -c1-400
curl -s http://127.0.0.1:$PORT/metrics > "$OUT/metrics.txt"
echo OPENLOOP_DONE
