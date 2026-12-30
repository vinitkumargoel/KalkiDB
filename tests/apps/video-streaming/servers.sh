#!/bin/bash
# servers.sh start|stop [members]: MongoDB on 27131 and KalkiDB on 27231 (and the two ports behind each, with 3 members), empty.
# start removes what was there. DATA is their folder, KALKIDB the program.
K=${KALKIDB:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}; D=${DATA:-/tmp/video-streaming}; N=${2:-1}
for i in 0 1 2; do
  docker rm -f vs-mongo$i >/dev/null 2>&1
  [ -f "$D/k$i.pid" ] && kill "$(cat "$D/k$i.pid")" 2>/dev/null
done
sleep 1
[ "$1" = stop ] && exit
rm -rf "$D"; mkdir -p "$D"
for ((i = 0; i < N; i++)); do
  docker run -d --name vs-mongo$i --network host mongo:9.0 --replSet rs0 --port $((27131 + i)) --bind_ip 127.0.0.1 --wiredTigerCacheSizeGB 1 >/dev/null
  mkdir -p "$D/k$i"
  setsid "$K" --dbpath "$D/k$i" --port $((27231 + i)) --replSet rs0 --dashboard off ${KARGS} >"$D/k$i.log" 2>&1 &
  echo $! >"$D/k$i.pid"
done
sleep 4
python3 - "$N" <<'P'
import pymongo, sys, time
n = int(sys.argv[1])
for p in (27131, 27231):
    c = pymongo.MongoClient("127.0.0.1", p, directConnection=True)
    c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": i, "host": f"127.0.0.1:{p + i}", "priority": 2 if i == 0 else 1} for i in range(n)]})
    while not c.admin.command("hello")["isWritablePrimary"]:
        time.sleep(0.2)
    print(p, c.server_info()["version"])
P
