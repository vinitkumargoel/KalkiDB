#!/bin/bash
# servers.sh start|stop|kill|restart|wipe [mongodb|kalkidb]: MongoDB 9.0.9 (Docker, port 27140) and KalkiDB (port 27141), each a replica set of one.
# DATA is where they keep files (default /tmp/ad-bidding), KALKIDB the program.
H=$(cd "$(dirname "$0")" && pwd); D=${DATA:-/tmp/ad-bidding}; K=${KALKIDB:-$H/../../../target/release/kalkidb}
port() { [ "$1" = kalkidb ] && echo 27141 || echo 27140; }
start() {
  mkdir -p "$D/$1"
  if [ "$1" = kalkidb ]; then
    setsid "$K" --port 27141 --bind_ip 127.0.0.1 --dbpath "$D/kalkidb" --replSet ads --dashboard off >>"$D/kalkidb.log" 2>&1 & echo $! >"$D/kalkidb.pid"
  elif docker inspect ad-bidding-mongodb >/dev/null 2>&1; then docker start ad-bidding-mongodb >/dev/null
  else docker run -d --name ad-bidding-mongodb --network host mongo:9.0.9 --port 27140 --bind_ip 127.0.0.1 --replSet ads --wiredTigerCacheSizeGB 3 >/dev/null; fi
  node "$H/lib/ready.js" "$(port "$1")"
}
stop() { # $2 is the signal
  if [ "$1" = kalkidb ]; then P=$(cat "$D/kalkidb.pid"); kill -"$2" "$P" 2>/dev/null; while kill -0 "$P" 2>/dev/null; do sleep .05; done
  elif [ "$2" = KILL ]; then docker kill ad-bidding-mongodb >/dev/null; else docker stop ad-bidding-mongodb >/dev/null; fi
}
for s in ${2:-mongodb kalkidb}; do case $1 in
  start) start $s ;; stop) stop $s TERM ;; kill) stop $s KILL ;; restart) stop $s KILL; start $s ;;
  wipe) if [ $s = kalkidb ]; then stop $s KILL; rm -rf "$D/kalkidb" "$D/kalkidb.log"; else docker rm -f -v ad-bidding-mongodb >/dev/null; fi ;;
esac; done
