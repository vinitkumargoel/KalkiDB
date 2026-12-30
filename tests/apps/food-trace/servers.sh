#!/bin/bash
# servers.sh start|stop [mongo|kalki|both] [memory] [cpus]: the servers in equal containers, each a replica set of one member.
# MongoDB listens on 27117, KalkiDB on 27118. A start empties $DATA (default /tmp/food-trace) unless KEEP is set.
# For the fuzzers, which make thousands of collections: MARGS="--wiredTigerEngineConfigString=file_manager=(close_idle_time=5,close_scan_interval=2,close_handle_minimum=100)"
K=${KALKI:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}; D=${DATA:-/tmp/food-trace}
which=${2:-both}; M=${3:-4g}; C=${4:-2}
[ $which = both ] && which="mongo kalki"
for w in $which; do
  docker rm -f ft-$w >/dev/null 2>&1
  [ "$1" = stop ] && continue
  [ -n "$KEEP" ] || rm -rf $D/$w; mkdir -p $D/$w
  lim="${CPUSET:+--cpuset-cpus $CPUSET} --network host -m $M --memory-swap $M --cpus $C -v $D/$w:/data/db"
  if [ $w = mongo ]; then p=27117; docker run -d --name ft-mongo $lim mongo:9.0.9 --replSet rs0 --port $p --bind_ip 127.0.0.1 $MARGS >/dev/null
  else p=27118; docker run -d --name ft-kalki $lim -v $K:/k:ro --entrypoint /k mongo:9.0.9 --dbpath /data/db --port $p --replSet rs0 --dashboard off $KARGS >/dev/null; fi
  python3 - $p <<'P'
import pymongo, sys, time
p = int(sys.argv[1]); c = pymongo.MongoClient('127.0.0.1', p, directConnection=True, serverSelectionTimeoutMS=8000)
c.admin.command('ping')
try: c.admin.command('replSetInitiate', {'_id': 'rs0', 'members': [{'_id': 0, 'host': f'127.0.0.1:{p}'}]})
except pymongo.errors.OperationFailure as e:
    if e.code != 23: raise
while not c.admin.command('hello').get('isWritablePrimary'): time.sleep(.1)
P
done
