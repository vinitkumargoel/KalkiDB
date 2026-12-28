#!/usr/bin/env python3
"""Indexes are built and dropped, and documents deleted and changed in masses, while others read, write and keep snapshots: an index must
find what a scan finds, a snapshot must stay as it is, everyone must get on meanwhile, and all has to be right in the end.
usage: builds.py <server binary> <free port> [seconds] [seed]"""
import subprocess, sys, tempfile, time, shutil, threading, random, os
import pymongo
from pymongo.errors import PyMongoError
binary, port, secs, seed = sys.argv[1], int(sys.argv[2]), float((sys.argv[3:4] or [20])[0]), int((sys.argv[4:5] or [random.randrange(1 << 30)])[0])
d=tempfile.mkdtemp(prefix="builds"); p=subprocess.Popen([binary,"--dbpath",d,"--port",str(port),"--replSet","rs"],stdout=open(d+"/log","w"),stderr=subprocess.STDOUT)
C=lambda: pymongo.MongoClient("127.0.0.1",port,directConnection=True,socketTimeoutMS=60000)
bad=[]
try:
    time.sleep(.5); a=C(); a.admin.command("replSetInitiate",{"_id":"rs","members":[{"_id":0,"host":f"127.0.0.1:{port}"}]})
    while not a.admin.command("hello")["isWritablePrimary"]: time.sleep(.05)
    R=random.Random(seed); n=[0]
    def doc(R): n[0]+=1; return {"_id":n[0]*1000+R.randrange(1000),"u":n[0]*1000+R.randrange(1000),"a":R.randrange(500),"l":[R.randrange(300) for _ in range(R.choice([0,1,5,40]))],"p":"x"*R.choice([5,200,9000])}
    c=a.t.c; [c.insert_many([doc(R) for _ in range(1000)],ordered=False) for _ in range(12)]
    stop=time.time()+secs; slow={}; done={}
    def go(name,f,k):
        x=C().t.c; r=random.Random(seed*100+k)
        while time.time()<stop:
            t=time.time()
            try: f(x,r)
            except PyMongoError as e:
                if getattr(e,"code",None) not in (24,175,27,276,43,11000,112,251,65,85,86,26,11601) and "hint provided" not in str(e): bad.append(f"{name}: {e!r}"[:300])
            slow[name]=max(slow.get(name,0),time.time()-t); done[name]=done.get(name,0)+1
    def read(x,r): x.find_one({"_id":r.randrange(10**7)}); time.sleep(.001)
    def snap(x,r):
        with x.database.client.start_session() as s, s.start_transaction():
            m=x.count_documents({"a":{"$gte":0}},session=s); k=len(list(x.find({},{"_id":1},session=s)))
            if m!=k: bad.append(f"snapshot: {m} and {k}")
    def ins(x,r): x.insert_many([doc(r) for _ in range(r.choice([1,50,1000]))],ordered=False)
    def upd(x,r): x.update_many({"a":r.randrange(500)},{"$set":{"a":r.randrange(500),"l":[r.randrange(300)]}})
    def dele(x,r):
        lo=r.randrange(450); x.delete_many({"a":{"$gte":lo,"$lt":lo+r.choice([1,60])}}); time.sleep(.02)
    def txn(x,r):
        with x.database.client.start_session() as s, s.start_transaction():
            for _ in range(5): x.insert_one(doc(r),session=s); x.update_one({"a":r.randrange(500)},{"$set":{"a":r.randrange(500)}},session=s); x.delete_one({"a":r.randrange(500)},session=s)
    IDX=[("a",{}),("l",{}),("u",{"unique":True}),("a",{"partialFilterExpression":{"a":{"$gt":100}},"name":"part"}),([("l",1),("a",1)],{"name":"la"}),([("a","hashed")],{"name":"h"})]
    def build(x,r):
        k,o=r.choice(IDX); nm=x.create_index(k,**o); check(x,nm,r) if r.random()<.5 else None
        if r.random()<.7: x.drop_index(nm)
    def several(x,r):
        # in one command they are built side by side, all of them or none
        ms=[pymongo.IndexModel(k,**o) for k,o in r.sample(IDX,r.randint(2,5))]; names=x.create_indexes(ms)
        for nm in names: check(x,nm,r)
        for nm in names:
            if r.random()<.7: x.drop_index(nm)
    def check(x,nm,r):
        with x.database.client.start_session() as s, s.start_transaction():
            f={"a":{"$gt":100,"$lt":100+r.randrange(300)}} if nm in ("a_1","part","la","u_1") else {"l":r.randrange(300)} if nm=="l_1" else {"a":r.randrange(500)}
            scan=sorted(v["_id"] for v in x.find(f,{"_id":1},session=s).hint([("$natural",1)])); ix=sorted(v["_id"] for v in x.find(f,{"_id":1},session=s).hint(nm))
            if scan!=ix: bad.append(f"{nm} {f}: scan {len(scan)}, index {len(ix)}")
    ts=[threading.Thread(target=go,args=(nm,f,k)) for k,(nm,f) in enumerate([("read",read),("read",read),("snap",snap),("insert",ins),("insert",ins),("update",upd),("delete",dele),("txn",txn),("build",build),("build",build),("build",several)])]
    [t.start() for t in ts]; [t.join() for t in ts]
    for k,o in IDX: c.create_index(k,**o)
    v=a.t.command("validate","c",full=True)
    if not v["valid"]: bad.append(str(v)[:500])
    N=c.count_documents({}); print("seed",seed,"docs",N,"keys",v.get("keysPerIndex"),"slowest",{k:round(x,2) for k,x in slow.items()},"done",done)
    if v["keysPerIndex"]["u_1"]!=N: bad.append("u")
    for k, most in {"read": 5, "insert": 10, "delete": 60, "build": 60}.items():
        if slow.get(k, 0) > most: bad.append(f"{k} took {slow[k]:.1f} s")
    print("FAILED" if bad else "fine", len(bad), bad[:4])
finally:
    p.kill(); p.wait(); shutil.rmtree(d)
sys.exit(bool(bad))
