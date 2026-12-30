#!/bin/bash
# features.sh <uri of MongoDB> <uri of KalkiDB> [languages]   what each language's driver and mappers do, on both; prints what differs
cd $(dirname $(readlink -f $0)); T=$(mktemp -d)
for l in ${3:-python node go java csharp php ruby rust c}; do ( for d in m k; do u=$1; [ $d = k ] && u=$2; timeout 120 ./run.sh $l feature "$u" 2>$T/$l.$d.err | sed -E 's/"clusterTime" : \{[^}]*\} \}//g; s/"operationTime" : \{[^}]*\} \}//g' > $T/$l.$d; done
 echo "== $l: $(wc -l < $T/$l.m) steps"; diff $T/$l.m $T/$l.k | cut -c1-${W:-700} ) & done; wait; echo "answers are in $T"
