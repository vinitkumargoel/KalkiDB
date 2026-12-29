"""loss.py ROUND MODE: exact check. 128 connections each insert 1, 2, 3... and set their own counter, beside 64 connections of load; kill; then every confirmed write is looked for.
MODE default (no write concern sent), w1 (j: false) or j (j: true)."""
from shared import *
import threading, random, multiprocessing as mp
rnd,mode=int(sys.argv[1]),sys.argv[2]; W,C=4,32
wc={"default":{},"w1":{"writeConcern":{"w":1,"j":False}},"j":{"writeConcern":{"w":1,"j":True}}}[mode]
def worker(k,q):
    ws=[Quick() for _ in range(C)]; ok=[[0,0] for _ in ws]; n=0
    def send(w,cmd): w.id+=1; b=struct.pack("<Ix",0)+bson.encode(cmd); w.sock.sendall(struct.pack("<iiii",16+len(b),w.id,0,2013)+b)
    def recv(w):
        size=struct.unpack("<i",w.read(4))[0]; r=bson.decode(w.read(size-4)[17:]); return r["ok"]==1 and r["n"]==1 and "writeErrors" not in r and "writeConcernError" not in r
    for i,w in enumerate(ws): send(w,{"insert":"cnt","documents":[{"_id":k*C+i,"v":0}],"$db":"loss"}); assert recv(w)
    alive=set(range(C))
    while alive:
        n+=1
        for part in 0,1:
            for i in list(alive):
                c=k*C+i
                try: send(ws[i],{"insert":"seq","documents":[{"_id":c*10**9+n,"pad":"x"*100}],**wc,"$db":"loss"} if part==0 else {"update":"cnt","updates":[{"q":{"_id":c},"u":{"$set":{"v":n}}}],**wc,"$db":"loss"})
                except Exception: alive.discard(i)
            for i in list(alive):
                try:
                    if recv(ws[i]): ok[i][part]=n
                    else: raise RuntimeError("refused")
                except RuntimeError: raise
                except Exception: alive.discard(i)
    q.put((k,ok))
for db in dbs(rnd):
    n=1000000; p=pristine(db,n); cp(p,"run"); s=Server(db,"run"); q=mp.Queue(); ps=[mp.Process(target=worker,args=(k,q)) for k in range(W)]; [x.start() for x in ps]
    bg=sp.Popen(["taskset","-c","2,3",B+"/load2",str(PORT),"write","64","2","60",str(n),"0"],stdout=sp.DEVNULL,stderr=sp.DEVNULL)
    time.sleep(5+random.random()*3); s.kill(); got=dict(q.get() for _ in ps); [x.join() for x in ps]; bg.wait()
    s=Server(db,"run"); w=Quick(); ci=li=lu=lc=0; conf_u=0; affected=0
    for k in range(W):
        for i,(a,b) in enumerate(got[k]):
            c=k*C+i; r=w.run({"aggregate":"seq","pipeline":[{"$match":{"_id":{"$gt":c*10**9,"$lte":c*10**9+a}}},{"$count":"n"}],"cursor":{},"$db":"loss"})["cursor"]["firstBatch"]; have=r[0]["n"] if r else 0
            f=w.run({"find":"cnt","filter":{"_id":c},"$db":"loss"})["cursor"]["firstBatch"]; v=f[0]["v"] if f else 0
            ci+=a; conf_u+=b; li+=a-have; lu+=max(0,b-v); affected+=(have<a or v<b)
    va=w.run({"validate":"seq","full":True,"$db":"loss"})
    rec(test="loss",db=db,round=rnd,mode=mode,confirmed_inserts=ci,lost_inserts=li,confirmed_updates=conf_u,lost_updates=lu,connections_affected=affected,connections=W*C,valid=va["valid"]); w.close(); s.stop(); rm("run")
