#!/usr/bin/env bash
# Phase 1.5 R-11: open-loop overload of `nmm serve` without a client-side queue.
# Measures closed-loop capacity (bench/p14/openloop.py, concurrency 32), then offers 100 %, 120 %
# and 200 % of it open-loop with bench/p15/openloop2.py, then 50 % to check recovery. Server
# /metrics are captured before and after each phase for server-side accounting.
# Usage: overload_runs.sh BIN STORE OUTDIR [DURATION_S] [CAPACITY]   (CAPACITY: reuse a measured value)
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; ST=$2; OUT=$3; DUR=${4:-30}; CAP=${5:-}
mkdir -p "$OUT"
sha256sum "$BIN" > "$OUT/binary.sha256"
Q="$OUT/queries.txt"
[ -s "$Q" ] || python3 -I - "$Q" <<'EOF'
import sys
sys.path.insert(0, "bench/p12")
from http_search import gen_queries
out = []
for j, d in enumerate(["bench-data/source", "bench-data/trajectories", "bench-data/scale/swezero"]):
    out += [x["q"].replace("\n", " ") for x in gen_queries(d, 300, 7000 + j)]
open(sys.argv[1], "w").write("\n".join(q for q in out if q.strip()) + "\n")
EOF
PORT=${PORT:-7815}
"$BIN" serve --store "$ST" --listen 127.0.0.1:$PORT --threads 8 > "$OUT/server.log" 2>&1 &
SRV=$!
trap 'kill $SRV 2>/dev/null || true; wait $SRV 2>/dev/null || true' EXIT
until curl -sf http://127.0.0.1:$PORT/healthz > /dev/null; do sleep 0.2; done
NS=source,trajs,swezero
python3 -I bench/p14/openloop.py --port $PORT --mode capacity --concurrency 8 --duration 10 --queries "$Q" --ns $NS --out "$OUT/warmup.json" > /dev/null
if [ -z "$CAP" ]; then
  python3 -I bench/p14/openloop.py --port $PORT --mode capacity --concurrency 32 --duration "$DUR" --queries "$Q" --ns $NS --put-frac 0.02 --out "$OUT/capacity.json" > /dev/null
  CAP=$(python3 -c "import json;print(json.load(open('$OUT/capacity.json'))['ok_per_s'])")
fi
echo "$CAP" > "$OUT/capacity.txt"
for phase in 100 120 200 r50; do
  pct=${phase#r}
  rate=$(python3 -c "print(round($CAP*$pct/100,1))")
  curl -s http://127.0.0.1:$PORT/metrics > "$OUT/metrics-before-$phase.txt"
  python3 -I bench/p15/openloop2.py --port $PORT --rate "$rate" --duration "$DUR" --queries "$Q" --ns $NS --put-frac 0.02 \
    --seed "$((pct * 7 + 1))" --out "$OUT/open-$phase.json" | cut -c1-300
  sleep 2
  curl -s http://127.0.0.1:$PORT/metrics > "$OUT/metrics-after-$phase.txt"
  kill -0 $SRV  # the server must still be running
done
grep VmHWM /proc/$SRV/status > "$OUT/rss.txt" || true
