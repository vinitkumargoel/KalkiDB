#!/bin/bash
# The benchmark: bench.sh <runs>. Each server alone, in a container with 2 cores (0 and 1) and 4 GB, on a new volume of the same disk.
# The client has cores 2 and 3. Both confirm a write once it is on the disk (w: majority, j: true). Appends to $OUT (bench.jsonl).
cd "$(dirname "$0")"; K=${KALKIDB_BIN:-$PWD/../../../target/release/kalkidb}; export OUT=${OUT:-$PWD/bench.jsonl}
one() { # name, run, then the container's arguments
  local name=$1 run=$2; shift 2; docker rm -f rent-bench >/dev/null 2>&1; docker volume rm rent-bench >/dev/null 2>&1
  docker run -d --name rent-bench --network host --cpuset-cpus 0,1 --memory 4g --memory-swap 4g -v rent-bench:/data/db "$@" >/dev/null
  taskset -c 2,3 node bench.js "mongodb://127.0.0.1:27601/?directConnection=true" "$name/$run" "${SECS:-2}" "${N:-30000}"
  local anon=$(awk '/^RssAnon/{print $2}' /proc/$(docker inspect -f '{{.State.Pid}}' rent-bench)/status); docker stop -t 60 rent-bench >/dev/null
  local disk=$(docker run --rm -v rent-bench:/d --entrypoint du mongo:9.0.9 -sb /d | cut -f1); local log=$(docker run --rm -v rent-bench:/d --entrypoint bash mongo:9.0.9 -c 'du -sbc /d/journal 2>/dev/null | tail -1' | cut -f1)
  echo "{\"label\":\"$name/$run\",\"op\":\"memory and disk\",\"ownMemoryMB\":$((anon/1024)),\"diskMB\":$((disk/1048576)),\"ofThatJournalMB\":$((${log:-0}/1048576))}" | tee -a "$OUT"; docker rm -f rent-bench >/dev/null; docker volume rm rent-bench >/dev/null; }
for i in $(seq 1 "${1:-1}"); do
  one mongodb "$i" mongo:9.0.9 --port 27601 --bind_ip 127.0.0.1 --replSet rs0
  one kalkidb "$i" --user 0 -v "$K:/kalkidb:ro" --entrypoint /kalkidb mongo:9.0.9 --port 27601 --dbpath /data/db --replSet rs0 --dashboard off
done
