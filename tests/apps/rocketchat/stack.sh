#!/bin/bash
# stack.sh <name> <mongo|kalki|shadow> : Rocket.Chat and its database in one network namespace of their own.
#   shadow: Rocket.Chat uses MongoDB (27018), and KalkiDB (27019) gets every command too, through ../shadow.py.
# Needs Docker and "cargo build --release". IMAGE: another version of Rocket.Chat. TEST_MODE: "api" for 9.x, "true" for 6.x. WORK: where results go.
set -eu
S=$1; KIND=$2; HERE=$(cd "$(dirname "$0")" && pwd); REPO=$(cd "$HERE/../../.." && pwd)
BUILD=${CARGO_TARGET_DIR:-$REPO/target}/release; WORK=${WORK:-/tmp/rocketchat}; IMAGE=${IMAGE:-rocketchat/rocket.chat:9.1.2}; mkdir -p "$WORK/out" "$WORK/py"
[ -d "$WORK/py/pymongo" ] || pip install -q --target "$WORK/py" pymongo
docker rm -f "$S-ns" "$S-db" "$S-db2" "$S-shadow" "$S-rc" "$S-bin" >/dev/null 2>&1 || true
docker network create "net-$S" >/dev/null 2>&1 || true
docker run -d --name "$S-ns" --network "net-$S" node:24-bookworm sleep infinity >/dev/null
docker run -d --name "$S-bin" --network "net-$S" --network-alias httpbin.dev kong/httpbin >/dev/null
N="--network container:$S-ns"
mongo() { docker run -d --name "$1" $N mongo:9.0 mongod --replSet rs0 --port "$2" --bind_ip 127.0.0.1 >/dev/null; }
kalki() { docker run -d --name "$1" $N -v "$BUILD:/k:ro" mongo:9.0 bash -c "mkdir -p /tmp/d && exec /k/kalkidb --dbpath /tmp/d --port $2 --replSet rs0 --dashboard off" >/dev/null; }
init() { for _ in $(seq 40); do docker exec "$S-db" mongosh --quiet --port "$1" --eval "try{rs.status().ok}catch(e){rs.initiate({_id:'rs0',members:[{_id:0,host:'127.0.0.1:$1'}]}).ok}" >/dev/null 2>&1 && return; sleep 0.5; done; exit 1; }
case $KIND in
  mongo) mongo "$S-db" 27017; init 27017 ;;
  kalki) kalki "$S-db" 27017; init 27017 ;;
  shadow)
    mongo "$S-db" 27018; kalki "$S-db2" 27019; init 27018; init 27019; sleep 3
    docker run -d --name "$S-shadow" $N -v "$REPO/tests:/t:ro" -v "$WORK/py:/py:ro" -v "$WORK/out:/out" -e PYTHONPATH=/py -e PYTHONDONTWRITEBYTECODE=1 python:3.13-slim \
      python3 -u /t/apps/rocketchat/record.py --listen 27017 --mongodb 27018 --ours 27019 --out "/out/differences-$S.jsonl" >/dev/null ;;
esac
sleep 3
docker run -d --name "$S-rc" $N -e "TEST_MODE=${TEST_MODE:-api}" -e EXIT_UNHANDLEDPROMISEREJECTION=true -e "MONGO_URL=mongodb://127.0.0.1:27017/rocketchat?replicaSet=rs0" \
  -e HEAP_USAGE_PERCENT=99 -e HTTP_SOCKET_TIMEOUT_MS=120000 -e OVERWRITE_SETTING_Log_Level=0 -e Federation_Service_Enabled=true -e Federation_Service_Domain=rc.host "$IMAGE" >/dev/null
for _ in $(seq 100); do docker exec "$S-ns" curl -sf -o /dev/null http://127.0.0.1:3000/livez && { echo "$S is up"; exit 0; }; sleep 2; done
echo "$S did not start"; docker logs --tail 40 "$S-rc"; exit 1
