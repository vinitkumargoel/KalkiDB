# compares what is stored, the indexes and the full change stream history of two servers that got the same commands
import sys,collections,json,datetime
from pymongo import MongoClient
from bson import json_util, Timestamp
A=MongoClient('mongodb://127.0.0.1:27018/?directConnection=true'); B=MongoClient('mongodb://127.0.0.1:27019/?directConnection=true')
print({x:(list(x_.server_info()['version'] for x_ in [c])) for x,c in (('A',A),('B',B))})
def norm(v,ids=True):
    if isinstance(v,dict): return {k:norm(x) for k,x in sorted(v.items())}
    if isinstance(v,list): return [norm(x) for x in v]
    return v
a,b=A.rocketchat,B.rocketchat
ca={c['name']:c for c in a.list_collections()}; cb={c['name']:c for c in b.list_collections()}
print('collections',len(ca),len(cb),set(ca)^set(cb))
for n in sorted(set(ca)&set(cb)):
    x,y=dict(ca[n]),dict(cb[n]); x.get('info',{}).pop('uuid',0); y.get('info',{}).pop('uuid',0)
    if x!=y: print('options',n,x,y)
    if ca[n]['type']=='view': continue
    ix,iy=(sorted((json_util.dumps(norm(i)) for i in d[n].list_indexes())) for d in (a,b))
    if ix!=iy: print('indexes',n,[i for i in ix if i not in iy],[i for i in iy if i not in ix])
    dx={json_util.dumps(d['_id']):norm(d) for d in a[n].find()}; dy={json_util.dumps(d['_id']):norm(d) for d in b[n].find()}
    if set(dx)^set(dy): print('ids',n,len(dx),len(dy),list(set(dx)^set(dy))[:4])
    df=[k for k in dx if k in dy and json_util.dumps(dx[k])!=json_util.dumps(dy[k])]
    if df:
        k=df[0]; fs=[f for f in set(dx[k])|set(dy[k]) if dx[k].get(f)!=dy[k].get(f)]
        print('docs',n,len(df),'of',len(dx),fs,[(str(dx[k].get(f))[:120],str(dy[k].get(f))[:120]) for f in fs[:2]])
def events(c,full):
    first=next(c.local.oplog.rs.find({'ns':{'$regex':'^rocketchat'}}).sort('$natural',1).limit(1))['ts']
    out=[]
    with c.rocketchat.watch([],start_at_operation_time=first,max_await_time_ms=300,batch_size=5000,show_expanded_events=full) as s:
        idle=0
        while idle<4:
            e=s.try_next()
            if e is None: idle+=1; continue
            idle=0; out.append(e)
    return out
for full in (False,True):
    ea,eb=events(A,full),events(B,full); print('events',full,len(ea),len(eb))
    print(' A',collections.Counter(e['operationType'] for e in ea)); print(' B',collections.Counter(e['operationType'] for e in eb))
    by=lambda ev:(lambda d:[d[(e.get('ns',{}).get('coll'),json_util.dumps(e.get('documentKey')))].append(e) for e in ev] and d)(collections.defaultdict(list))
    da,db=by(ea),by(eb); bad=collections.Counter(); shown={}
    for k in set(da)|set(db):
        if len(da[k])!=len(db[k]): bad[(k[0],'count')]+=1; shown.setdefault((k[0],'count'),(k,[e['operationType'] for e in da[k]],[e['operationType'] for e in db[k]])); continue
        for x,y in zip(da[k],db[k]):
            for f in set(x)|set(y):
                if f in('_id','clusterTime','wallTime','collectionUUID','lsid'): continue
                if norm(x.get(f))!=norm(y.get(f)): bad[(k[0],f)]+=1; shown.setdefault((k[0],f),(str(x.get(f))[:700],str(y.get(f))[:700]))
    print(' differences',bad)
    for k,v in list(shown.items())[:12]: print('  ',k,'\n     mongo',v[-2],'\n     kalki',v[-1])
