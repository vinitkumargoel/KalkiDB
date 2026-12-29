#!/bin/bash
# round.sh <round> <sizes...>: both servers in turns at each size, the order alternating
r=$1; shift
for n in "$@"; do
  o="kalkidb mongodb"; [ $((r%2)) = 0 ] && o="mongodb kalkidb"
  for k in $o; do python3 /home/user/w/growth.py /home/user/w/results.jsonl $r $k $n || echo "FAILED $r $k $n"; done
done
