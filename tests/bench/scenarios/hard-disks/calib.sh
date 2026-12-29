#!/bin/bash
# calib.sh <device> : what the disk does by itself, one JSON line each. Writes to the device!
D=$1; S=$(blockdev --getsize64 $D); IN=$((S/100*99/1048576*1048576))
f(){ n=$1; shift; fio --filename=$D --direct=1 --ioengine=libaio --time_based --runtime=${T:-7} --norandommap --randrepeat=0 --output-format=json --name=x "$@" | python3 -c "
import json,sys; j=json.load(sys.stdin)['jobs'][0]; x=j['read'] if j['read']['total_ios'] else j['write']; p=x['clat_ns'].get('percentile',{})
print(json.dumps(dict(test='$n',MB_s=round(x['bw_bytes']/1e6,1),iops=round(x['iops'],1),mean_ms=round(x['clat_ns']['mean']/1e6,2),p99_ms=round(p.get('99.000000',0)/1e6,1))),flush=True)"; }
f seqread-outer --rw=read --bs=1M --iodepth=2
f seqread-inner --rw=read --bs=1M --iodepth=2 --offset=$IN
f seqread-128k-qd1 --rw=read --bs=128k --iodepth=1
f seqwrite-outer --rw=write --bs=1M --iodepth=4
for q in 1 4 16 32 256; do f randread-4k-qd$q --rw=randread --bs=4k --iodepth=$q; done
f randread-4k-qd1-first10GB --rw=randread --bs=4k --iodepth=1 --size=10G
f randread-4k-qd32-first10GB --rw=randread --bs=4k --iodepth=32 --size=10G
T=15 f randwrite-4k-qd256 --rw=randwrite --bs=4k --iodepth=256
f append-4k-flush-each --rw=write --bs=4k --iodepth=1 --fdatasync=1
f randwrite-4k-flush-each --rw=randwrite --bs=4k --iodepth=1 --fdatasync=1
