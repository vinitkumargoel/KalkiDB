#!/bin/bash
# servers.sh start|stop|kill|wipe kalkidb|mongodb    Each is a replica set of one member: MongoDB 9.0.9 (Docker) on 27517, KalkiDB on 27518.
set -e
D=${DATA:-/tmp/insurance}; K=${KALKIDB_BIN:-$(dirname "$0")/../../../target/release/kalkidb}; mkdir -p "$D"
[ "$2" = kalkidb ] && P=27518 || P=27517
case $1 in
start)
  if [ "$2" = kalkidb ]; then mkdir -p "$D/kalkidb"; setsid "$K" --port $P --dbpath "$D/kalkidb" --replSet rs --dashboard off >>"$D/kalkidb.log" 2>&1 & echo $! >"$D/kalkidb.pid"
  elif docker inspect insurance-mongodb >/dev/null 2>&1; then docker start insurance-mongodb >/dev/null
  else docker run -d --name insurance-mongodb --network host mongo:9.0.9 --port $P --bind_ip 127.0.0.1 --replSet rs --wiredTigerCacheSizeGB 2 >/dev/null; fi
  node "$(dirname "$0")/lib.js" wait $P ;;
stop) if [ "$2" = kalkidb ]; then kill "$(cat "$D/kalkidb.pid")"; sleep 1; else docker stop insurance-mongodb >/dev/null; fi ;;
kill) if [ "$2" = kalkidb ]; then kill -9 "$(cat "$D/kalkidb.pid")"; sleep 0.2; else docker kill insurance-mongodb >/dev/null; fi ;;
wipe) if [ "$2" = kalkidb ]; then rm -rf "$D/kalkidb"; else docker rm -f -v insurance-mongodb >/dev/null; fi ;;
esac
