#!/usr/bin/env python3
"""distinct over random documents: the values it reads through an index have to be those of the documents, with writes in
between. Usage: distinct.py <port> <seed>. Uses a database of its own, dst<seed>."""
import pymongo, random, bson, sys
from bson import Int64
c=pymongo.MongoClient(port=int(sys.argv[1]),directConnection=True)["dst"+sys.argv[2]]; R=random.Random(int(sys.argv[2])); n=0
val=lambda:R.choice([R.randrange(30),R.random()*3//.5,Int64(R.randrange(20)),R.choice("abcdef")*R.randrange(1,4),None,{'c':R.randrange(4)},True,bson.Decimal128(str(R.randrange(5))),b'x',bson.ObjectId(b'%012d'%R.randrange(9))])
for round in range(40):
    c.drop_collection('t'); t=c.t; simple=round%3==0
    v=(lambda:R.randrange(50)) if simple else val
    idx=R.choice([[('a',1)],[('a',-1)],[('a',1),('b',1)],[('b',-1),('a',1)],[('a',1),('b',-1)]]); t.create_index(idx,name='i')
    for part in range(4):
        t.insert_many([{k:v() for k in 'ab' if R.random()<.95} for _ in range(R.choice([20,1500]))])
        t.delete_many({'b':v()}); t.update_many({'a':v()},{'$set':{'a':v()}})
        for _ in range(25):
            lo,hi=v(),v()
            q=R.choice([{},{idx[0][0]:lo},{idx[0][0]:{'$gt':lo}},{idx[0][0]:{'$gte':lo,'$lt':hi}},{idx[0][0]:{'$in':[lo,hi,v()]}},{'a':{'$gte':lo},'b':{'$lte':hi}},{'a':{'$in':[lo,hi]},'b':{'$gt':v()}}])
            k=R.choice('ab')
            f=lambda d:{(type(x).__name__ if not isinstance(x,(int,float,Int64,bson.Decimal128)) or isinstance(x,bool) else 'n',str(float(str(x))) if isinstance(x,(int,float,bson.Decimal128)) and not isinstance(x,bool) else str(x)) for x in d}
            got=c.command({'distinct':'t','key':k,'query':q})['values']; want=f(d.get(k) for d in t.find(q,hint=[('$natural',1)]) )
            n+=1; g=f(got); 
            if g-{('NoneType','None')}!=want-{('NoneType','None')} or len(g)!=len(got) or (('NoneType','None') in g)-(('NoneType','None') in want)>0: print(idx,k,q,sorted(g^want)[:5],len(got)); raise SystemExit(1)
print('ok',n)
