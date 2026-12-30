#!/bin/bash
# bench.sh <out folder> [passes] [seconds] [repeats]: the benchmark on each server alone, in turn, with 4 GB and cores 0 and 1. The load comes from cores 2 and 3.
# Both are replica sets of one with their own default settings, and each write waits for the disk (w: majority, j: true).
cd "$(dirname "$0")"; out=$1; mkdir -p $out; unset MARGS KARGS KEEP
(cd bench && go build -o $out/ftbench .) || exit 1
size() {   # name, moment: memory of the server's own (not the file cache), and the data folder
  pid=$(docker inspect -f '{{.State.Pid}}' ft-$1); anon=$(awk '/RssAnon/{print $2}' /proc/$pid/status); rss=$(awk '/VmRSS/{print $2}' /proc/$pid/status)
  echo "{\"db\": \"$1\", \"size\": \"$2\", \"own_mb\": $((anon/1024)), \"rss_mb\": $((rss/1024)), \"disk_mb\": $(du -sm --apparent-size ${DATA:-/tmp/food-trace}/$1 | cut -f1), \"disk_used_mb\": $(du -sm ${DATA:-/tmp/food-trace}/$1 | cut -f1)}" | tee -a $out/results.jsonl; }
./servers.sh stop
for pass in $(seq ${2:-2}); do
  order="mongo kalki"; [ $((pass % 2)) = 0 ] && order="kalki mongo"
  for w in $order; do
    CPUSET=0,1 ./servers.sh start $w 4g 2; p=27117; [ $w = kalki ] && p=27118
    size $w "empty, pass $pass"
    taskset -c 2,3 $out/ftbench "mongodb://127.0.0.1:$p" $w $out/results.jsonl ${3:-3} 0; sleep 10; size $w "filled, pass $pass"
    KEEP=1 taskset -c 2,3 $out/ftbench "mongodb://127.0.0.1:$p" $w $out/results.jsonl ${3:-3} ${4:-3}; size $w "after the run, pass $pass"
    ./servers.sh stop $w
  done
done
