#!/bin/bash
# bench.sh [rounds] [seconds for each operation]     Both databases in containers with the same limits, one at a time, on cores 0 and 1. The players are on cores 2 and 3.
cd "$(dirname "$0")"; K=${KALKIDB:-$(cd ../../.. && pwd)/target/release/kalkidb}; O=${OUT:-/tmp/multiplayer-game/bench}; mkdir -p "$O"; cp "$K" "$O/kalkidb"
limits="--network host --cpuset-cpus 0,1 --memory ${MEMORY:-4g} --memory-swap ${MEMORY:-4g}"
for round in $(seq "${1:-3}"); do
  order="mongodb kalkidb"; [ $((round % 2)) = 0 ] && order="kalkidb mongodb"
  for w in $order; do
    docker rm -f game-bench >/dev/null 2>&1; docker volume rm game-bench >/dev/null 2>&1
    if [ $w = mongodb ]; then docker run -d --name game-bench $limits -v game-bench:/data/db mongo:9.0.9 --port 27501 --bind_ip 127.0.0.1 --replSet rs >/dev/null
    else docker run -d --name game-bench $limits -v game-bench:/data/db -v "$O/kalkidb:/kalkidb:ro" --entrypoint /kalkidb mongo:9.0.9 --port 27502 --bind_ip 127.0.0.1 --dbpath /data/db --replSet rs --dashboard off >/dev/null; fi
    node init.mjs $w && taskset -c 2,3 node bench.mjs $w "${2:-5}" "$O/$w-$round.json" || { docker logs game-bench | tail -5; exit 1; }
  done
done
docker rm -f game-bench >/dev/null; docker volume rm game-bench >/dev/null
node report.mjs "$O"
