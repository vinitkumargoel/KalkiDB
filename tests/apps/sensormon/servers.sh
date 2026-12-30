#!/bin/bash
# servers.sh start|stop [memory] [cpus]: both servers in equal containers, KalkiDB on 27118 and MongoDB on 27117
K=${KALKI:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}; D=${DATA:-/tmp/sensormon}
docker rm -f sm-mongo sm-kalki >/dev/null 2>&1
[ "$1" = stop ] && exit
M=${2:-1g}; C=${3:-2}
[ -n "$KEEP" ] || rm -rf $D/mongo $D/kalki; mkdir -p $D/mongo $D/kalki
docker run -d --name sm-mongo --network host -m $M --memory-swap $M --cpus $C -v $D/mongo:/data/db mongo:9.0 --replSet rs0 --port 27117 --bind_ip 127.0.0.1 >/dev/null
docker run -d --name sm-kalki --network host -m $M --memory-swap $M --cpus $C -v $D/kalki:/data/db -v $K:/k:ro --entrypoint /k mongo:9.0 --dbpath /data/db --port 27118 --replSet rs0 $KARGS >/dev/null
sleep 5
python3 - <<'P'
import pymongo
for p in (27117,27118):
    try: pymongo.MongoClient('127.0.0.1',p,directConnection=True).admin.command('replSetInitiate',{'_id':'rs0','members':[{'_id':0,'host':f'127.0.0.1:{p}'}]})
    except Exception as e: print(p, e)
P
