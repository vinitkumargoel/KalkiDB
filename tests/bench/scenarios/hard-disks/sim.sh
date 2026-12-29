#!/bin/bash
# sim.sh up <7200|15000> | down      the simulated disk as $HDD/dev (a link to a loop device), backing file in $HDD
set -e; H=/root/hdd; cd $H
case $1 in
down) mountpoint -q $H/m && umount $H/m; [ -e dev ] && losetup -d $(readlink dev) && rm dev; sleep .5; for i in 1 2 3 4 5; do umount $H/disk 2>/dev/null && break; sleep .5; done; pkill -x hdd || true; sleep .2; ! mountpoint -q $H/disk; rm -f $H/back;;
up) touch disk; mkdir -p m; rm -f back; setsid chrt -r 1 taskset -c 2,3 ./hdd $2 $H/disk $H/back >hdd.log 2>&1 & sleep 1; cat hdd.log
  L=$(losetup -f --show --direct-io=on --sector-size 4096 $H/disk); ln -sfn $L dev; Q=/sys/block/$(basename $L)/queue
  echo mq-deadline >$Q/scheduler; echo 64 >$Q/nr_requests; echo 1 >$Q/rotational; echo 128 >$Q/read_ahead_kb; grep -H . $Q/{scheduler,nr_requests,rotational,read_ahead_kb,write_cache,dma_alignment,max_sectors_kb,logical_block_size}; losetup -l $L;;
esac
