#!/bin/bash
# standalone.sh MEMORY CPUS: both servers without a replica set, plus KalkiDB with --compress on 27119
K=${KALKI:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}; D=${DATA:-/tmp/sensormon}
docker rm -f sm-mongo sm-kalki sm-kalkiz >/dev/null 2>&1; rm -rf $D/mongo $D/kalki $D/kalkiz; mkdir -p $D/mongo $D/kalki $D/kalkiz
L="--network host -m $1 --memory-swap $1 --cpus $2"
docker run -d --name sm-mongo $L -v $D/mongo:/data/db mongo:9.0 --port 27117 --bind_ip 127.0.0.1 ${MARGS} >/dev/null
docker run -d --name sm-kalki $L -v $D/kalki:/data/db -v $K:/k:ro --entrypoint /k mongo:9.0 --dbpath /data/db --port 27118 >/dev/null
docker run -d --name sm-kalkiz $L -v $D/kalkiz:/data/db -v $K:/k:ro --entrypoint /k mongo:9.0 --dbpath /data/db --port 27119 --compress >/dev/null
sleep 5
