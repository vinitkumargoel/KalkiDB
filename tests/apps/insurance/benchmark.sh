#!/bin/bash
# benchmark.sh [rounds] [copies]: both databases in containers with 2 cores and 4 GB, one at a time, the program on the other cores. Needs insurance_1 from run.js on both servers of servers.sh.
set -e
cd "$(dirname "$0")"; R=${1:-3}; COPIES=${2:-150}; O=${OUT:-/tmp/insurance/bench}; mkdir -p "$O"; K=$(realpath "${KALKIDB_BIN:-../../../target/release/kalkidb}")
LIM="--cpuset-cpus 0,1 --memory 4g --memory-swap 4g --network host"
start() { # server round
  docker rm -fv bench >/dev/null 2>&1 || true
  if [ "$1" = kalkidb ]; then docker run -d --name bench $LIM -v "$K:/kalkidb:ro" -v /data/db --entrypoint /kalkidb mongo:9.0.9 --port 27530 --bind_ip 127.0.0.1 --dbpath /data/db --replSet rs --dashboard off >/dev/null
  else docker run -d --name bench $LIM mongo:9.0.9 --port 27530 --bind_ip 127.0.0.1 --replSet rs >/dev/null; fi
  node lib.js wait 27530 >/dev/null; }
size() { docker exec bench sh -c 'du -sm /data/db | cut -f1; grep -E "^(anon) " /sys/fs/cgroup/memory.stat 2>/dev/null || grep -E "^(rss) " /sys/fs/cgroup/memory/memory.stat; grep -E "VmHWM|VmRSS" /proc/1/status'; }
for i in $(seq "$R"); do for w in $([ $((i % 2)) = 1 ] && echo mongodb kalkidb || echo kalkidb mongodb); do
  start $w; export MONGODB="mongodb://127.0.0.1:27530/?replicaSet=rs" KALKIDB="mongodb://127.0.0.1:27530/?replicaSet=rs"
  [ -f "$O/seed.archive.json" ] || { echo "make it first: node seedfile.js"; exit 1; }
  taskset -c 2,3 node seedfile.js load $w "$COPIES" >"$O/load-$w-$i.txt"; sleep 3; size >"$O/size-$w-$i-loaded.txt"
  taskset -c 2,3 node bench.js $w "$O/$w-$i.json"; size >"$O/size-$w-$i-after.txt"; docker stop -t 30 bench >/dev/null; docker start bench >/dev/null; node lib.js wait 27530 >/dev/null; sleep 2; size >"$O/size-$w-$i-restarted.txt"
done; done; docker rm -fv bench >/dev/null; node table.js "$O"
