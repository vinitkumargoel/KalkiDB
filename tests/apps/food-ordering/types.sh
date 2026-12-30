#!/bin/bash
# types.sh <uri of MongoDB> <uri of KalkiDB>   every language writes every type, every language reads what each has written; prints what differs between the servers and between readers' bytes
cd $(dirname $(readlink -f $0)); L="python node go java csharp php ruby rust c"; T=$(mktemp -d)
for d in m k; do u=$1; [ $d = k ] && u=$2
 for l in $L; do ./run.sh $l types-write "$u" > $T/w.$l.$d 2>&1 || { echo "$d: $l did not write"; tail -2 $T/w.$l.$d; }; done
 for l in $L; do ./run.sh $l types-read "$u" > $T/r.$l.$d 2>&1 || { echo "$d: $l did not read"; tail -2 $T/r.$l.$d; } & done; wait
done
for l in $L; do echo "$l: writes $(wc -l < $T/w.$l.m) lines, reads $(wc -l < $T/r.$l.m) lines"; diff $T/w.$l.m $T/w.$l.k; diff $T/r.$l.m $T/r.$l.k | cut -c1-400; done; echo "answers are in $T"
