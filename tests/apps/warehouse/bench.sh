#!/bin/bash
# Both servers in turn, each alone in a container of 4 GB and 2 cores with an empty folder, three times. Then the table.
cd "$(dirname "$0")"; R=${1:-/tmp/warehouse-bench.jsonl}; rm -f $R
for i in 1 2 3; do for s in $([ $((i % 2)) = 1 ] && echo mongo kalki || echo kalki mongo); do ./servers.sh only $s 4g 2 && python3 bench.py $s $i $R || exit 1; done; done
./servers.sh stop; python3 bench_table.py $R
