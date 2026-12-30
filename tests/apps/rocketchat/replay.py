# every kind of read Rocket.Chat sent, on the large data, on both servers: same answer? how much slower?
import sys,json,time,re,collections
from pymongo import MongoClient
from bson import json_util
from bson.son import SON
P=[27018,27019]; D=[MongoClient(f'mongodb://127.0.0.1:{p}/?directConnection=true',socketTimeoutMS=60000).rocketchat for p in P]
did=lambda p,i:f"{p}{i:07d}xxxxxxxxx"[:17]
ROOM={'big':did('r',0),'mid':did('r',40)}; USER=did('u',21)
def sub(v,room,key='',coll=''):
    """the same query about the seeded people and rooms"""
    if isinstance(v,dict):
        return {k:sub(x,room,k if not k.startswith('$') else key,coll) for k,x in v.items()}
    if isinstance(v,list): return [sub(x,room,key,coll) for x in v]
    if isinstance(v,str) and len(v)>8:
        if key in('rid','roomId') or key=='_id' and coll=='rocketchat_room': return room
        if key in('u._id','userId','uid','mentions._id','starred._id','replies') or key=='_id' and coll=='users': return USER
        if key in('u.username','username'): return 'person21'
        if key=='_id' and coll=='rocketchat_message': return did('m',200)
        if key=='tmid': return did('m',200)
        if key=='_id' and coll=='rocketchat_subscription': return did('s',11)
    return v
def norm(v):
    if isinstance(v,dict): return {k:norm(x) for k,x in sorted(v.items())}
    if isinstance(v,list): return [norm(x) for x in v]
    if isinstance(v,float): return 'NaN' if v!=v else int(v) if abs(v)<1e18 and v==int(v) else v
    return v
def run(d,c):
    t=time.perf_counter()
    try:
        r=d.command(SON(c),maxTimeMS=30000); 
        if 'cursor' in r: x=r['cursor']['firstBatch'],bool(r['cursor']['id']); 
        else: x=[{k:v for k,v in r.items() if k in('n','values')}],False
        if x[1]: d.command({'killCursors':r['cursor']['ns'].split('.',1)[1],'cursors':[r['cursor']['id']]})
    except Exception as e: x=[{'error':getattr(e,'code',None) or str(e)[:100]}],False
    return x,(time.perf_counter()-t)*1000
rows=[];n=collections.Counter();seen=set(); began=time.time()
for l in open(sys.argv[1]):
    c0=json_util.loads(l)
    for tag,room in ROOM.items():
        c=sub(c0,room,'',c0[next(iter(c0))]); s=json_util.dumps(c)
        if s in seen: continue
        seen.add(s); c.pop('cursor',None) if 'aggregate' not in c else None
        res=[];ms=[]
        for d in D:
            a,t=run(d,c); ts=[t]
            for _ in range(2):
                if t<3000: ts.append(run(d,c)[1])
            res.append(a);ms.append(min(ts))
        x,y=(norm(r[0]) for r in res); k=lambda z:sorted(json_util.dumps(i) for i in z)
        verdict='same' if x==y and res[0][1]==res[1][1] else 'order' if k(x)==k(y) else 'DIFF'
        n[verdict]+=1; rows.append((verdict,ms[0],ms[1],s,str(x)[:500],str(y)[:500],len(x),len(y)))
    if time.time()-began>float(sys.argv[2]): print('stopped early'); break
print(n,'mongo %.0f ms, kalki %.0f ms in all'%(sum(r[1] for r in rows),sum(r[2] for r in rows)))
json.dump(rows,open('/out/replay.json','w'))
print('--- slower on kalki');
for r in sorted(rows,key=lambda r:r[1]-r[2])[:25]: print('%.1f -> %.1f ms'%(r[1],r[2]),r[0],r[6],r[7],r[3][:420])
