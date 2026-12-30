#!/bin/bash
# bench.sh <file for the results> <rounds>    measures dbload/ on the containers b-mongo (27128) and b-kalki (27129), made with
#   servers.sh up <name> <kind> <port> --cpuset-cpus 0,1 -m 4g --memory-swap 4g      and filled by one run of seed.py.
# One database runs at a time, on cores 0 and 1. The client has cores 2 and 3. The order changes with each round.
out=$1 L=${DBLOAD:-/tmp/dbload}
for r in $(seq $2); do
  o="b-mongo:27128 b-kalki:27129"; [ $((r % 2)) = 0 ] && o="b-kalki:27129 b-mongo:27128"
  for x in $o; do
    n=${x%:*} p=${x#*:}; docker start $n >/dev/null; until taskset -c 2,3 $L -port $p -people 1 -seconds 0.2 -warm 0.1 -only "sign-in check" >/dev/null 2>&1; do sleep 0.5; done
    taskset -c 2,3 $L -port $p -people 32 -warm 1.5 -seconds 5 | sed "s/^{/{\"db\":\"$n\",\"round\":$r,/" >> $out
    taskset -c 2,3 $L -port $p -people 1 -warm 0.5 -seconds 2 | sed "s/^{/{\"db\":\"$n\",\"round\":$r,/" >> $out
    m=$(awk '/RssAnon/{print int($2/1024)}' /proc/$(docker inspect -f '{{.State.Pid}}' $n)/status)
    docker stop -t 60 $n >/dev/null
    echo "{\"db\":\"$n\",\"round\":$r,\"op\":\"memory\",\"own_mb\":$m,\"disk_mb\":$(du -sm --exclude=logs ${DATA:-/tmp/appsmith-test}/$n | cut -f1)}" >> $out
  done
done
