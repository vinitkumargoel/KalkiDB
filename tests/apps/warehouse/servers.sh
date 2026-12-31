#!/bin/bash
# servers.sh start [memory] [cpus] | stop | only mongo|kalki [memory] [cpus]
# Both servers in containers with equal limits, one-member replica sets: MongoDB on 27117, KalkiDB on 27118.
# start empties $DATA (default /tmp/warehouse) unless KEEP=1. "only" runs one of them alone, for benchmarks.
K=${KALKI:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}; D=${DATA:-/tmp/warehouse}
docker rm -f wh-mongo wh-kalki >/dev/null 2>&1
[ "$1" = stop ] && exit
W=both; if [ "$1" = only ]; then W=$2; shift; fi
M=${2:-4g}; C=${3:-2}
run() {
 [ -n "$KEEP" ] || docker run --rm -v $D:/d --entrypoint rm mongo:9.0 -rf /d/$1; mkdir -p $D/$1
 if [ $1 = mongo ]; then docker run -d --name wh-mongo --network host -m $M --memory-swap $M --cpus $C -v $D/mongo:/data/db mongo:9.0 --replSet rs0 --port 27117 --bind_ip 127.0.0.1 $MARGS >/dev/null
 else docker run -d --name wh-kalki --network host -m $M --memory-swap $M --cpus $C -v $D/kalki:/data/db -v $K:/k:ro --entrypoint /k mongo:9.0 --dbpath /data/db --port 27118 --replSet rs0 --dashboard off $KARGS >/dev/null; fi
}
[ $W = kalki ] || run mongo; [ $W = mongo ] || run kalki
python3 - $W <<'P'
import pymongo, sys, time
for name, p in (("mongo", 27117), ("kalki", 27118)):
    if sys.argv[1] not in ("both", name): continue
    c = pymongo.MongoClient('127.0.0.1', p, directConnection=True, serverSelectionTimeoutMS=60000)
    try: c.admin.command('replSetInitiate', {'_id': 'rs0', 'members': [{'_id': 0, 'host': f'127.0.0.1:{p}'}]})
    except pymongo.errors.OperationFailure as e:
        if e.code != 23: print(name, e)
    while not c.admin.command('hello').get('isWritablePrimary'): time.sleep(.1)
    print(name, c.admin.command('buildInfo')['version'], 'ready')
P
