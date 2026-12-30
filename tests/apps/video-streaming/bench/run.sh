#!/bin/bash
# run.sh [rounds] [seconds]: the servers one at a time, each in a container of the same image with cores 0 and 1 and 4 GB; the load generator has the others.
# ONLY="part of a name" measures only that.
# A replica set of one member, default settings. Every round starts with an empty folder. Results in $OUT ($D/out), then report.py makes the tables.
cd "$(dirname "$0")"; D=${D:-/tmp/vs-bench}; K=${KALKIDB:-$(cd ../../../.. && pwd)/target/release/kalkidb}; ROUNDS=${1:-3}; SECS=${2:-6}
[ -d "$D/ops" ] || python3 make.py "$D"
go build -o "$D/bench" . || exit 1
O=${OUT:-$D/out}; mkdir -p "$O"
look() { # name of the moment, output file
  local p; p=$(docker inspect -f '{{.State.Pid}}' vs-bench)
  echo "$1 $(awk '/RssAnon|RssFile|VmHWM/{printf "%s%s ", $1, $2}' /proc/$p/status) disk:$(du -sk "$D/db" | cut -f1)" | tee -a "$2"
}
for ((n = 1; n <= ROUNDS; n++)); do
  order="mongodb kalkidb"; ((n % 2)) || order="kalkidb mongodb"
  for s in $order; do
    o=$O/$s-$n; docker rm -f vs-bench >/dev/null 2>&1; rm -rf "$D/db" "$o"*; mkdir -p "$D/db"
    run="docker run -d --name vs-bench --network host --cpuset-cpus 0,1 -m 4g --memory-swap 4g -v $D/db:/data/db"
    if [ $s = mongodb ]; then $run mongo:9.0 --replSet rs0 --port 27331 --bind_ip 127.0.0.1 >/dev/null
    else $run -v "$K":/k:ro --entrypoint /k mongo:9.0 --dbpath /data/db --port 27331 --replSet rs0 --dashboard off >/dev/null; fi
    sleep 4; python3 -c "
import pymongo,time
c=pymongo.MongoClient('127.0.0.1',27331,directConnection=True); c.admin.command('replSetInitiate',{'_id':'rs0','members':[{'_id':0,'host':'127.0.0.1:27331'}]})
while not c.admin.command('hello')['isWritablePrimary']: time.sleep(.2)"
    look idle "$o.mem"
    taskset -c 2,3 "$D/bench" "mongodb://127.0.0.1:27331/?directConnection=true" "$D" "$SECS" "$o.json" >"$o.txt" 2>&1 & b=$!
    until grep -q LOADED "$o.txt" 2>/dev/null || ! kill -0 $b 2>/dev/null; do sleep .5; done
    [ -n "$ONLY" ] || sleep 65; look loaded "$o.mem"; touch "$o.json.go"   # MongoDB writes a checkpoint every 60 seconds
    wait $b; look end "$o.mem"; echo "== $s, round $n"; cat "$o.txt"
  done
done
docker rm -f vs-bench >/dev/null; python3 report.py "$O"
