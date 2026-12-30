#!/bin/bash
# servers.sh start kalki|mongo [members]   |  stop kalki|mongo   |  uri kalki|mongo
# Replica sets on ports 27201.. (KalkiDB) and 27301.. (MongoDB). MONGO_ROOT is an unpacked mongo:9.0.9 image, or MONGOD a program.
# SERVER_CPUS=0,1 pins the servers. OFF=1000 moves the ports, DATA the folder, for a second pair.
D=${DATA:-/tmp/food}; R=${MONGO_ROOT:-/tmp/mongo/root}; KALKI=${KALKI:-$(dirname $(readlink -f $0))/../../../target/release/kalkidb}
db=$2; [ "$db" = kalki ] && P=$((27200 + ${OFF:-0})) || P=$((27300 + ${OFF:-0}))
PIN=; [ -n "$SERVER_CPUS" ] && PIN="taskset -c $SERVER_CPUS"
mongod() { if [ -n "$MONGOD" ]; then exec $PIN $MONGOD "$@"; else exec $PIN $R/lib64/ld-linux-x86-64.so.2 --library-path $R/usr/lib/x86_64-linux-gnu:$R/lib/x86_64-linux-gnu $R/usr/bin/mongod "$@"; fi; }
one() { mkdir -p $D/$db$1
  if [ $db = kalki ]; then ( exec setsid $PIN $KALKI --port $((P+$1)) --dbpath $D/$db$1 --replSet food --dashboard off $EXTRA >>$D/$db$1.log 2>&1 ) &
  else ( export -f mongod; mongod --port $((P+$1)) --dbpath $D/$db$1 --replSet food --bind_ip 127.0.0.1 --setParameter enableTestCommands=0 >>$D/$db$1.log 2>&1 ) & fi
  echo $! > $D/$db$1.pid; }
case $1 in
 one) one $3;;
 start) n=${3:-1}; mkdir -p $D; for i in $(seq $n); do one $i; done
  /tmp/venv/bin/python3 - $P $n <<'P'
import sys,time,pymongo
p,n=int(sys.argv[1]),int(sys.argv[2])
c=pymongo.MongoClient("127.0.0.1",p+1,directConnection=True,serverSelectionTimeoutMS=30000)
for i in range(1,n+1): pymongo.MongoClient("127.0.0.1",p+i,directConnection=True).admin.command("ping")
try: c.admin.command("replSetInitiate",{"_id":"food","members":[{"_id":i,"host":f"127.0.0.1:{p+i}"} for i in range(1,n+1)]})
except pymongo.errors.OperationFailure as e: print(e.code)
def up(i):
    try: return pymongo.MongoClient("127.0.0.1",p+i,directConnection=True).admin.command("hello")["isWritablePrimary"]
    except pymongo.errors.AutoReconnect: return False  # KalkiDB begins anew inside its process after the first copy
while not any([up(i) for i in range(1,n+1)]): time.sleep(.1)
print("ready", c.server_info()["version"])
P
  ;;
 stop) for f in $D/$db*.pid; do kill $(cat $f) 2>/dev/null; done; sleep 1.5; rm -f $D/$db*.pid;;
 wipe) rm -rf $D/$db[0-9]*;;
 uri) echo "mongodb://$(for i in $(seq ${3:-1}); do printf "127.0.0.1:$((P+i)),"; done | sed 's/,$//')/?replicaSet=food";;
esac
