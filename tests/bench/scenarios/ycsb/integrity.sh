# each reply checked against what was written; no cancelled operations, so any error counts
cd /opt/b; W=/opt/goy/dl/github.com/pingcap/go-ycsb@v1.0.3/workloads/workload
for d in kalkidb mongodb; do exe=mongod; [ $d = kalkidb ] && exe=/kalkidb
docker rm -f ycsb-check >/dev/null 2>&1; docker run -d --name ycsb-check --network host -v /opt/k/kalkidb-21a66c9-tuned:/kalkidb:ro --user root --entrypoint $exe mongo:9 --dbpath /data/db --port 27200 --bind_ip 127.0.0.1 >/dev/null; sleep 5
C="-p recordcount=50000 -p dataintegrity=true -p silence=false -p threadcount=64 -p mongodb.url=mongodb://127.0.0.1:27200/ycsb?w=1 -p measurement.interval=1000"
/opt/goy/go-ycsb load mongodb -P ${W}a $C > raw/integrity-$d-load.txt 2>&1
for w in a b c f d e; do x="-p requestdistribution=zipfian -p maxscanlength=100"; [ $w = d ] && x=""; n=100000; [ $w = e ] && { n=10000; x="$x -p insertstart=0 -p table=t2"; /opt/goy/go-ycsb load mongodb -P ${W}a $C -p table=t2 >/dev/null 2>&1; }
/opt/goy/go-ycsb run mongodb -P $W$w $C $x -p operationcount=$n > raw/integrity-$d-$w.txt 2>&1; echo $d $w exit $? errors $(grep -ciE 'err|unexpected' raw/integrity-$d-$w.txt) $(grep -E '^(TOTAL|READ |UPDATE|INSERT|SCAN|READ_M)' raw/integrity-$d-$w.txt | cut -d, -f1,2 | tr '\n' ';'); done; docker rm -f ycsb-check >/dev/null; done
