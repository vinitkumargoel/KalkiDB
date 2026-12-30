# ../shadow.py, and one example of every kind of read goes to /out/reads.jsonl, for replay.py
import os,sys,re,json,threading
sys.path[:0]=[os.path.join(os.path.dirname(os.path.abspath(__file__)),d) for d in('..','../../harness')]
import shadow, bson
from bson import json_util
from lib import text
seen=set(); lock=threading.Lock(); out=open('/out/reads.jsonl','a')
old=shadow.Shadow.compare
def compare(self,cmd,theirs,ours,name):
    if name in('find','aggregate','count','distinct'):
        c={k:v for k,v in cmd.items() if k not in('lsid','txnNumber','startTransaction','autocommit','$clusterTime','readConcern','$db','maxTimeMS')}
        s=name+re.sub(r'ObjectId\([^)]*\)|"[^"]*"|Date\([^)]*\)|\b[0-9.]+L?\b|\[[^\[\]{}]*\]','?',text(c))[:3000]
        with lock:
            if s not in seen and '$changeStream' not in s:
                seen.add(s); out.write(json_util.dumps(c)+'\n'); out.flush()
    old(self,cmd,theirs,ours,name)
shadow.Shadow.compare=compare
import argparse,signal
p=argparse.ArgumentParser()
for a in('listen','mongodb','ours'): p.add_argument('--'+a,type=int)
p.add_argument('--host',default='127.0.0.1'); p.add_argument('--out')
s=shadow.Shadow(p.parse_args())
for n in(signal.SIGTERM,signal.SIGINT): signal.signal(n,s.summary)
s.run()
