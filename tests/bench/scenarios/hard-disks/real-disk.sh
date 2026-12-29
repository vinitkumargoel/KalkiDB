#!/bin/bash
# The same test on a real server disk. usage (as root): real-disk.sh <KalkiDB binary> <new folder on the disk to test> [rounds, 3]
# Needs Linux with 4 cores and 4 GB or more, Docker, gcc, Python 3 with pymongo (pip install pymongo), 15 GB free on that disk, and nothing else busy on it.
# About 15 minutes for each server and round. It only writes to the new folder, and deletes what it made there.
# Results: hard-disks-real.jsonl here, one line for each measurement; sum.py makes a table of them. Say with them which drive, controller and
# write cache it was: a RAID controller with a battery confirms writes at once, and then all rows with j: true are far faster for both servers.
set -eu; here=$(cd "$(dirname "$0")" && pwd); exe=$(realpath "$1"); dir=$2; rounds=${3:-3}; cd "$here"
[ -e "$dir" ] && { echo "$dir exists already: name a new folder"; exit 1; }; mkdir -p "$dir"; trap 'docker rm -f hdd-bench >/dev/null 2>&1 || true; rm -rf "$dir/data"; rmdir "$dir"' EXIT
src=$(df --output=source "$dir" | tail -1); fs=$(df --output=fstype "$dir" | tail -1); echo "disk: $src, $fs"; lsblk -s -o NAME,MODEL,ROTA,SCHED,SIZE,WCACHE "$src" 2>/dev/null || lsblk -s -o NAME,MODEL,ROTA,SCHED,SIZE "$src" || true
lsblk -s -n -o ROTA "$src" | grep -q 1 || echo "Note: the system does not call this a spinning disk (ROTA is 0)"
[ -x load ] || cc -O2 -pthread -o load load.c; docker pull -q mongo:9
# as on a server with 2 GB, whatever this one has; put back at the end
b=$(cat /proc/sys/vm/dirty_bytes) bb=$(cat /proc/sys/vm/dirty_background_bytes) r=$(cat /proc/sys/vm/dirty_ratio) br=$(cat /proc/sys/vm/dirty_background_ratio)
restore() { if [ "$b" != 0 ]; then echo "$b" >/proc/sys/vm/dirty_bytes; else echo "$r" >/proc/sys/vm/dirty_ratio; fi; if [ "$bb" != 0 ]; then echo "$bb" >/proc/sys/vm/dirty_background_bytes; else echo "$br" >/proc/sys/vm/dirty_background_ratio; fi; }
trap 'restore; docker rm -f hdd-bench >/dev/null 2>&1 || true; rm -rf "$dir/data"; rmdir "$dir"' EXIT
echo 419430400 >/proc/sys/vm/dirty_bytes; echo 209715200 >/proc/sys/vm/dirty_background_bytes
dbs=(kalkidb mongodb)
for n in $(seq "$rounds"); do for i in 0 1; do DISK=${LABEL:-real} python3 hdd.py hard-disks-real.jsonl "$n" "${dbs[$(((n+i)%2))]}" "$exe" "$dir"; done; done
python3 sum.py hard-disks-real.jsonl
