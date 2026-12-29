D=$1; f(){ n=$1; shift; fio --filename=$D --direct=1 --ioengine=psync --time_based --runtime=5 --output-format=json --name=x "$@" | python3 -c "
import json,sys; x=json.load(sys.stdin)['jobs'][0]['read']; print('$n',round(x['bw_bytes']/1e6,1),'MB/s',round(x['iops']),'iops mean us',round(x['clat_ns']['mean']/1e3,1))"; }
f write --rw=write --bs=1M --size=2G >/dev/null
f 4k --rw=read --bs=4k --size=2G; f 64k --rw=read --bs=64k --size=2G; f 128k --rw=read --bs=128k --size=2G
