#!/bin/bash
# servers.sh up <name> mongo|kalki <port> [docker options]   starts a one-member replica set "rs0" on 127.0.0.1:<port>, data in $DATA/<name>
# servers.sh down <name>                                     removes it and its data
# KALKI is the server's binary. Both run in the image mongo:9.0.9, so that they have the same system around them.
set -e
DATA=${DATA:-/tmp/appsmith-test}; KALKI=${KALKI:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}
case $1 in
  up)
    name=$2 kind=$3 port=$4; shift 4; mkdir -p "$DATA/$name"
    if [ $kind = mongo ]; then
      docker run -d --name $name --network host -v "$DATA/$name:/data/db" "$@" mongo:9.0.9 --replSet rs0 --port $port --bind_ip 127.0.0.1 >/dev/null
    else
      docker run -d --name $name --network host -v "$DATA/$name:/data/db" -v "$KALKI:/k:ro" "$@" --entrypoint /k mongo:9.0.9 --dbpath /data/db --replSet rs0 --port $port --dashboard off >/dev/null
    fi
    python3 - $port <<'P'
import sys, time, pymongo
p = int(sys.argv[1]); c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=30000)
try: c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{p}"}]})
except pymongo.errors.OperationFailure as e:
    if e.code != 23: raise
while not c.admin.command("hello").get("isWritablePrimary"): time.sleep(0.1)
print(c.server_info()["version"], "on", p)
P
    ;;
  down) docker rm -f $2 >/dev/null; docker run --rm -v "$DATA:/d" mongo:9.0.9 rm -rf "/d/${2:?}" ;;
esac
