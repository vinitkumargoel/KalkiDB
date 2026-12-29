"""Replaces random documents through a pipeline on our one-member replica set and on MongoDB's, and compares what the two
oplogs say changed. python3 tests/clients/oplogdiff.py <our port> <MongoDB port> <seed> <updates>"""
import sys,random,pymongo,bson
from bson import encode
P=[int(x) for x in sys.argv[1:3]]; R=random.Random(int(sys.argv[3])); N=int(sys.argv[4])
cs=[pymongo.MongoClient("127.0.0.1",p,directConnection=True) for p in P]
def val(d=0):
    return R.choice([lambda:R.randrange(9),lambda:"x"*R.randrange(12),lambda:R.random(),lambda:None,lambda:[val(1) for _ in range(R.randrange(8))] if d<1 else 1,lambda:{k:val(1) for k in R.sample("abcxyz",R.randrange(4))} if d<1 else 2,lambda:bson.Int64(3)])()
def doc(): return {k:val() for k in R.sample("abcxyzlm",R.randrange(1,6))}
def mut(d):
    d=dict(d)
    for _ in range(R.randrange(1,3)):
        k=R.choice("abcxyzlm")
        c=R.random()
        v=d.get(k)
        if c<.2: d.pop(k,None)
        elif isinstance(v,list) and v:
            v=list(v); i=R.randrange(len(v)); 
            if R.random()<.5: v[i]=val(1)
            else: v=v[:i]+[val(1) for _ in range(R.randrange(3))]
            if R.random()<.3: v.reverse()
            d[k]=v
        elif isinstance(v,dict) and v: v=dict(v); v[R.choice("abcxyz")]=val(1); d[k]=v
        else: d[k]=val()
    if R.random()<.2:
        l=list(d.items()); l.insert(R.randrange(len(l)+1),(R.choice('pqr'),val())); d=dict(l)
    if R.random()<.1:
        l=list(d.items()); R.shuffle(l); d=dict(l)
    return d
pairs=[]
for i in range(N):
    a=doc(); pairs.append(({"_id":i,**a},{"_id":i,**mut(a)}))
res=[]
for c in cs:
    t=c.dp.t; c.drop_database("dp"); t.insert_many([a for a,b in pairs])
    ts=c.local["oplog.rs"].find().sort("$natural",-1).limit(1)[0]["ts"]
    t.bulk_write([pymongo.UpdateOne({"_id":a["_id"]},[{"$replaceWith":{"$literal":b}}]) for a,b in pairs])
    res.append({e["o2"]["_id"]:e["o"] for e in c.local["oplog.rs"].find({"ts":{"$gt":ts},"ns":"dp.t","op":"u"})})
bad=0
for a,b in pairs:
    o,m=[r.get(a["_id"]) for r in res]
    if o!=m:
        bad+=1
        if bad<=12:
            d=(m if "diff" in m else o if o and "diff" in o else {}).get("diff",{})
            print(len(encode(b)),len(encode(d)),"\n  old",a,"\n  new",b,"\n  ours ",o,"\n  mongo",m)
print(bad,"of",N, "replaced by mongo", sum("diff" not in (x or {}) for x in res[1].values()))
sys.exit(bad > 0)
