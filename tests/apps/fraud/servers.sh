#!/bin/bash
# Starts both servers empty, each as a replica set of one. Set MONGOD and KALKID to the programs, PM and PK to other ports, DATA to another folder. usage: servers.sh start|stop
D=${DATA:-/tmp/fraud-data}; MONGOD=${MONGOD:-mongod}; export PM=${PM:-27118} PK=${PK:-27119}; KALKID=${KALKID:-$(dirname "$0")/../../../target/release/kalkidb}
stop() { for p in "$D"/*.pid; do [ -f "$p" ] && kill "$(cat "$p")" 2>/dev/null; done; sleep 2; }
case $1 in
stop) stop ;;
start) stop; rm -rf "$D"; mkdir -p "$D/m" "$D/k"
  setsid "$MONGOD" --port $PM --dbpath "$D/m" --replSet rs --bind_ip 127.0.0.1 --setParameter ttlMonitorSleepSecs=2 >"$D/m.log" 2>&1 & echo $! >"$D/m.pid"
  setsid "$KALKID" --port $PK --dbpath "$D/k" --replSet rs --dashboard off >"$D/k.log" 2>&1 & echo $! >"$D/k.pid"
  sleep 4; node --input-type=module -e '
  import { MongoClient } from "mongodb";
  for (const p of [process.env.PM, process.env.PK]) { const c = await MongoClient.connect(`mongodb://127.0.0.1:${p}/?directConnection=true`);
    await c.db("admin").command({ replSetInitiate: { _id: "rs", members: [{ _id: 0, host: `127.0.0.1:${p}` }] } });
    while (!(await c.db("admin").command({ hello: 1 })).isWritablePrimary) await new Promise((r) => setTimeout(r, 100));
    console.log(p, (await c.db("admin").command({ buildInfo: 1 })).version); await c.close(); }' ;;
esac
