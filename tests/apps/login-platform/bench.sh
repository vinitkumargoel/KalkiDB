#!/bin/bash
# One round: each server alone, on 2 cores and 4 GB (MongoDB's cache: its own default for that, 1.5 GB), the clients on the other cores.
# ./bench.sh <file for the numbers> [mongodb kalkidb] [seconds for each operation]
cd "$(dirname "$0")"; export CORES=0,1 MEMORY=4 CACHE=1.5
for s in ${2:-mongodb kalkidb}; do python3 servers.py stop; python3 servers.py start $s && taskset -c 2,3 node bench.js $s "$1" "${3:-4}"; python3 servers.py stop $s; done
