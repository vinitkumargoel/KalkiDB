#!/usr/bin/env python3
"""An index is dropped and made again under the same name, by one field and another by turns, while others count, find in batches and ask for
distinct values. Each must get all documents, or be told that the index is gone.
usage: sameindex.py <port> [seconds]      (a running server; replaces the database t)"""
import os, random, sys, threading, time
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.wire import Wire
from common import threads as thread_errors
thread_errors.watch()
P=int(sys.argv[1]);S=float(sys.argv[2]) if len(sys.argv)>2 else 20;N=60000
w=Wire(P); w.run({"drop":"c","$db":"t"})
for k in range(0,N,5000): w.run({"insert":"c","documents":[{"_id":i,"a":i%10,"b":(i*7)%10,"p":"x"*50} for i in range(k,k+5000)],"$db":"t"})
stop=[];st={"ok":0,"killed":0,"wrong":0,"failed":0}
def flip():
    x=Wire(P); r=random.Random(1)
    while not stop:
        for k in ("a","b"):
            a=x.run({"createIndexes":"c","indexes":[{"key":{k:1},"name":"i"}],"$db":"t"}); time.sleep(r.random()*.02); b=x.run({"dropIndexes":"c","index":"i","$db":"t"})
            for y in (a,b):
                if y.get("ok")!=1: raise RuntimeError("the index no longer changes: "+str(y)[:200])
def rd(s):
    y=Wire(P); r=random.Random(s)
    class X:
        def run(self,c):
            a=y.run(c)
            if a.get('ok')!=1: raise RuntimeError(('killed ' if a.get('code')==175 else 'other ')+str(a)[:200])
            return a
    x=X()
    while not stop:
        k=r.choice("ab"); v=r.randrange(10); how=r.randrange(4)
        try:
            if how==0:
                q=x.run({"count":"c","query":{k:v},"$db":"t"}); n=q["n"]
            elif how==1:
                q=x.run({"aggregate":"c","pipeline":[{"$match":{k:v,"p":{"$gt":""}}},{"$count":"n"}],"cursor":{},"$db":"t"}); n=q["cursor"]["firstBatch"][0]["n"] if q["cursor"]["firstBatch"] else 0
            elif how==2:
                q=x.run({"find":"c","filter":{k:v},"projection":{"_id":1},"batchSize":500,"$db":"t"}); ids=[d["_id"] for d in q["cursor"]["firstBatch"]]; c=q["cursor"]["id"]
                while c:
                    q=x.run({"getMore":c,"collection":"c","batchSize":2000,"$db":"t"}); ids+=[d["_id"] for d in q["cursor"]["nextBatch"]]; c=q["cursor"]["id"]
                n=len(set(ids)) if len(ids)==len(set(ids)) else -len(ids)
            else:
                q=x.run({"distinct":"c","key":k,"query":{},"$db":"t"}); n=N//10 if q["values"] and sorted(q["values"])==list(range(10)) else -1
            if n!=N//10: st["wrong"]+=1; st.setdefault("ex",[]).append((how,k,v,n))
            else: st["ok"]+=1
        except Exception as e:
            if "killed" in repr(e) or "dropped" in repr(e): st["killed"]+=1
            else: st["failed"]+=1; raise
T=[threading.Thread(target=rd,args=(i,)) for i in range(4)]+[threading.Thread(target=flip)]
[t.start() for t in T]; time.sleep(S); stop.append(1); [t.join() for t in T]
bad=bool(st["wrong"] or st["failed"] or not st["ok"] or thread_errors.failed())
print("WRONG" if bad else "OK",st); thread_errors.finish(bad)
