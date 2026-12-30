"""Random pipelines over the scores of text searches and distances. python3 meta.py <seed>   (pip install pymongo; ports 27301 MongoDB, 27302 KalkiDB)

Not shown, as seen before: other error codes, what only KalkiDB accepts, and reading the text score after $score (repro.mjs, 5)."""
import pymongo,random,sys,time,json,collections
A=pymongo.MongoClient('127.0.0.1',27301,directConnection=True).mt;B=pymongo.MongoClient('127.0.0.1',27302,directConnection=True).mt
seed=int(sys.argv[1]);R=random.Random(seed);db='m%d'%seed
A=A.client[db];B=B.client[db]
g=random.Random(3);D=[{'_id':i,'t':' '.join(g.choice('apple pear plum fig kiwi'.split()) for _ in range(g.randint(1,6))),'n':g.randint(0,20),'l':[g.randint(0,3) for _ in range(g.randint(0,3))],'loc':{'type':'Point','coordinates':[g.uniform(-9,9),g.uniform(-9,9)]}} for i in range(120)]
for d in (A,B): d.p.drop(); d.p.insert_many(D); d.p.create_index([('t','text')]); d.p.create_index([('loc','2dsphere')]); d.p.create_index('n'); d.drop_collection('v'); d.create_collection('v',viewOn='p',pipeline=[{'$match':{'n':{'$lt':15}}}])
TS={'$meta':'textScore'};GD={'$meta':'geoNearDistance'};W=lambda:R.choice(['apple','pear plum','apple -fig','"kiwi fig"'])
def head(k=None):
  k=k or R.choice('tttg')
  if k=='t': return [{'$match':{'$text':{'$search':W()},**({'n':{'$gt':R.randint(0,9)}} if R.random()<.3 else {})}}],TS
  return [{'$geoNear':{'near':{'type':'Point','coordinates':[1,2]},'key':'loc',**({'distanceField':'dd'} if R.random()<.5 else {}),**({'maxDistance':5e5} if R.random()<.5 else {})}}],GD
def mid(M,depth=0):
  return R.choice([lambda:{'$sort':{'s':M,'_id':1}} if M is TS else {'$sort':{'n':1,'_id':1}},lambda:{'$sort':{'n':-1,'_id':1}},lambda:{'$sort':{'n':1,'s':TS,'_id':1}},lambda:{'$limit':R.randint(1,30)},lambda:{'$set':{'q':M}},lambda:{'$set':{'q':{'$multiply':[M,'$n']}}},lambda:{'$unwind':'$l'},lambda:{'$project':{'n':1,'l':1,'q':M}},lambda:{'$match':{'n':{'$gt':3}}},lambda:{'$match':{'$expr':{'$gt':[M,1]}}},lambda:{'$skip':R.randint(0,4)},lambda:{'$replaceWith':{'$mergeObjects':['$$ROOT',{'z':M}]}},lambda:{'$setWindowFields':{'sortBy':{'_id':1},'output':{'w':{'$max':M,'window':{'documents':[-1,1]}}}}},lambda:{'$setWindowFields':{'partitionBy':'$n','sortBy':{'_id':1},'output':{'w':{'$sum':1}}}},lambda:{'$redact':{'$cond':[{'$gt':[M,0.8]},'$$KEEP','$$PRUNE']}},lambda:{'$lookup':{'from':R.choice('pv'),'as':'j','localField':'n','foreignField':'n','pipeline':[{'$sort':{'_id':1}},{'$limit':2},{'$project':{'n':1}}]}},lambda:{'$lookup':{'from':'p','as':'j','let':{'k':M},'pipeline':[{'$match':{'$expr':{'$eq':['$_id',{'$floor':'$$k'}]}}},{'$project':{'n':1,'k':'$$k'}}]}},lambda:{'$score':{'score':M}},lambda:{'$set':{'sc':{'$meta':'score'}}},lambda:{'$densify':{'field':'n','range':{'step':5,'bounds':[0,20]}}},lambda:{'$fill':{'sortBy':{'_id':1},'output':{'q':{'method':'locf'}}}},lambda:{'$facet':{'a':[{'$sort':{'_id':1}},{'$project':{'q':M}}]}} if depth==0 else {'$limit':9},lambda:{'$unionWith':{'coll':R.choice('pv'),'pipeline':(lambda h:h[0]+[{'$sort':{'_id':1}},{'$limit':9}])(head())}} if depth==0 else {'$skip':1}])()
def tail(M): return R.choice([lambda:[{'$group':{'_id':'$n','s':{'$sum':M},'m':{'$max':M}}},{'$sort':{'_id':1}}],lambda:[{'$group':{'_id':{'$floor':M},'c':{'$sum':1}}},{'$sort':{'_id':1}}],lambda:[{'$sort':{'s':TS,'_id':1}},{'$group':{'_id':'$n','f':{'$first':'$_id'}}},{'$sort':{'_id':1}}],lambda:[{'$project':{'q':M,'n':1}},{'$sort':{'_id':1}}],lambda:[{'$sort':{'s':TS,'_id':1,'l':1}},{'$limit':7}],lambda:[{'$group':{'_id':None,'t':{'$topN':{'n':3,'sortBy':{'n':1,'_id':1},'output':[M,'$_id']}}}}],lambda:[{'$bucket':{'groupBy':M,'boundaries':[0,1,2,1e9],'default':'x'}}],lambda:[{'$count':'c'}]])()
def rnd(x): return float('%.9g'%x) if isinstance(x,float) else {k:rnd(v) for k,v in x.items()} if isinstance(x,dict) else [rnd(v) for v in x] if isinstance(x,list) else x
def run(d,c,p,o):
  try: return ('ok',[rnd(x) for x in d[c].aggregate(p,**o)])
  except pymongo.errors.PyMongoError as e: return ('err',e.code,str((getattr(e,'details',None) or {}).get('errmsg'))[:170])
n=0;K=collections.defaultdict(list);end=time.time()+25;ok=0
while time.time()<end:
  h,M=head(); p=h+[y for _ in range(R.randint(0,4)) for y in (lambda x:([{'$sort':{'_id':1,'l':1}},x] if '$limit' in x or '$skip' in x else [x]))(mid(M))]+tail(M); c=R.choice('pppv')
  if R.random()<.15: p=[{'$match':{'_id':{'$lt':3}}},R.choice([lambda:{'$unionWith':{'coll':c,'pipeline':p}},lambda:{'$lookup':{'from':c,'as':'o','pipeline':p}},])()]; c='p'
  a,b=run(A,c,p,{}),run(B,c,p,{}); n+=1; ok+=a[0]=='ok' and a[1]!=[]
  if a!=b:
    k=('only mongo ok' if a[0]=='ok' else 'only kalki ok' if b[0]=='ok' else 'code' if a[1]!=b[1] else 'text') if 'err' in(a[0],b[0]) else 'values'
    if k=='values' and sorted(map(str,a[1]))==sorted(map(str,b[1])): k='order'
    if k in('text','order','only kalki ok','code') or (k=='only mongo ok' and '$score' in str(p)): continue
    K[k,(b[2] if k=='only mongo ok' else a[2] if a[0]=='err' else '')[-90:]].append((len(str(p)),c,p,a,b))
print(seed,n,'ok',ok)
for k,l in K.items():
  l.sort(key=lambda x:x[0]); 
  for x in l[:3]: print('##',k,len(l),x[1],json.dumps(x[2]),'\n   M',str(x[3])[:300],'\n   K',str(x[4])[:300])
A.client.drop_database(db);B.client.drop_database(db)
