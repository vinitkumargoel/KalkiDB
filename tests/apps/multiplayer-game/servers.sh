#!/bin/bash
# servers.sh start|stop|kill|wipe kalkidb|mongodb       one replica set of one member each: MongoDB on 27501, KalkiDB on 27502
D=${DATA:-/tmp/multiplayer-game}; mkdir -p "$D"
K=${KALKIDB:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}
case $1 in
start) if [ "$2" = kalkidb ]; then mkdir -p "$D/kalkidb"
    setsid "$K" --port 27502 --dbpath "$D/kalkidb" --replSet rs --dashboard off >>"$D/kalkidb.log" 2>&1 & echo $! >"$D/kalkidb.pid"
  else docker start game-mongodb >/dev/null 2>&1 || docker run -d --name game-mongodb --network host mongo:9.0.9 --port 27501 --bind_ip 127.0.0.1 --replSet rs --wiredTigerCacheSizeGB 3 >/dev/null; fi
  node "$(dirname "$0")/init.mjs" "$2";;
stop) if [ "$2" = kalkidb ]; then kill "$(cat "$D/kalkidb.pid")"; while kill -0 "$(cat "$D/kalkidb.pid")" 2>/dev/null; do sleep .05; done; else docker stop game-mongodb >/dev/null; fi;;
kill) if [ "$2" = kalkidb ]; then kill -9 "$(cat "$D/kalkidb.pid")"; while kill -0 "$(cat "$D/kalkidb.pid")" 2>/dev/null; do sleep .02; done; else docker kill game-mongodb >/dev/null; fi;;
wipe) if [ "$2" = kalkidb ]; then rm -rf "$D/kalkidb" "$D/kalkidb.log"; else docker rm -f game-mongodb >/dev/null 2>&1; fi;;
esac
