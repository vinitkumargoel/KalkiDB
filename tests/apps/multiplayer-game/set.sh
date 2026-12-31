#!/bin/bash
# set.sh start|stop|kill|stepdown       a KalkiDB replica set of three on 27511 to 27513. kill: kill -9 of the primary, then starts it again
D=${DATA:-/tmp/multiplayer-game}; K=${KALKIDB:-$(cd "$(dirname "$0")/../../.." && pwd)/target/release/kalkidb}
up() { mkdir -p "$D/m$1"; setsid "$K" --port $1 --dbpath "$D/m$1" --replSet g3 --dashboard off >>"$D/m$1.log" 2>&1 & echo $! >"$D/m$1.pid"; }
js() { node --input-type=module -e "import { MongoClient } from 'mongodb'; const at = (p) => MongoClient.connect('mongodb://127.0.0.1:' + p + '/?directConnection=true', { serverSelectionTimeoutMS: 3000 }); const primary = async () => { for (const p of [27511, 27512, 27513]) try { const c = await at(p); if ((await c.db('admin').command({ hello: 1 })).isWritablePrimary) return [p, c]; await c.close(); } catch {} return []; }; $1; process.exit();"; }
cd "$(dirname "$0")"
case $1 in
start) for p in 27511 27512 27513; do up $p; done; sleep 0.5
  js "const c = await at(27511); await c.db('admin').command({ replSetInitiate: { _id: 'g3', members: [0, 1, 2].map((i) => ({ _id: i, host: '127.0.0.1:' + (27511 + i) })) } }).catch((e) => console.log(e.message)); while (!(await primary())[0]) await new Promise((r) => setTimeout(r, 100)); console.log('set ready')";;
stop) for p in 27511 27512 27513; do kill "$(cat "$D/m$p.pid")"; done;;
kill) p=$(js "console.log((await primary())[0] || '')"); [ -n "$p" ] && kill -9 "$(cat "$D/m$p.pid")" && sleep 1.5 && up $p;;
stepdown) js "const [, c] = await primary(); if (c) await c.db('admin').command({ replSetStepDown: 5, force: true }).catch(() => {})";;
esac
