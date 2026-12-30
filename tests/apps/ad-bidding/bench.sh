#!/bin/bash
# bench.sh [rounds]: the main operations on both databases, one database at a time, in containers of 2 cores (0 and 1) and 4 GB. The clients have cores 2 and 3.
# Each round makes new servers, loads the same data and runs bench.js. The results go to $OUT (default /tmp/ad-bidding/bench.jsonl); bench.js table prints them.
H=$(cd "$(dirname "$0")" && pwd); K=$(realpath "${KALKIDB:-$H/../../../target/release/kalkidb}"); OUT=${OUT:-/tmp/ad-bidding/bench.jsonl}; mkdir -p "$(dirname "$OUT")"
LIMITS="--network host --cpuset-cpus 0,1 --memory 4g --memory-swap 4g --entrypoint /usr/bin/env"
for r in ${ROUNDS:-$(seq "${1:-3}")}; do
  [ $((r % 2)) = 1 ] && order="mongodb kalkidb" || order="kalkidb mongodb"
  for s in $order; do
    docker rm -f -v ads-bench >/dev/null 2>&1
    if [ $s = mongodb ]; then docker run -d --name ads-bench $LIMITS mongo:9.0.9 mongod --port 27150 --bind_ip 127.0.0.1 --replSet ads --dbpath /data/db >/dev/null
    else docker run -d --name ads-bench $LIMITS -v "$K:/kalkidb:ro" mongo:9.0.9 /kalkidb --port 27150 --bind_ip 127.0.0.1 --replSet ads --dbpath /data/db --dashboard off >/dev/null; fi
    node "$H/lib/ready.js" 27150 >/dev/null && taskset -c 2,3 node "$H/bench.js" run $s $r >>"$OUT" || { echo "$s failed in round $r"; docker logs --tail 5 ads-bench; }
    docker rm -f -v ads-bench >/dev/null 2>&1
  done
done
node "$H/bench.js" table "$OUT"
