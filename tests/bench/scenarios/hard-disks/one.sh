#!/bin/bash
# one.sh <rpm> <round> <db> [phase] : a new simulated disk with a new ext4, made the same way each time, then one round of one server
set -e; cd /root/hdd; docker rm -f hdd-bench >/dev/null 2>&1 || true; ./sim.sh down 2>/dev/null; ./sim.sh up $1 >/dev/null
# made on the backing file, because on a disk of 8 TB it takes minutes; the journal is in the middle of the disk, as mkfs puts it
mkfs.ext4 -b 4096 -q -F -i 4194304 -E nodiscard,lazy_itable_init=0,lazy_journal_init=0,hash_seed=11111111-2222-3333-4444-555555555555 back; sync -f back; blockdev --flushbufs dev; mount -o noinit_itable dev m
mkdir -p m/srv/db; echo 419430400 >/proc/sys/vm/dirty_bytes; echo 209715200 >/proc/sys/vm/dirty_background_bytes   # 20% and 10% of 2 GB, as on a server of that size
DISK=sim-$1 python3 hdd.py ${OUT:-results.jsonl} $2 $3 /root/kalkidb /root/hdd/m/srv/db ${4:-both}
[ -n "$KEEP" ] || ./sim.sh down
