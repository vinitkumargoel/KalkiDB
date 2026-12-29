"""$out and $merge: what they leave behind, in every mode, with other fields to join on, and what they refuse."""
import bson, pymongo
from bson import SON, Timestamp
DATA = {'s': [{'_id': 1}]}
SRC = [{'_id': 1, 'k': 1, 'b': 1, 'a': 2}, {'_id': 2, 'k': 2, 'z': {'q': 1}}, {'_id': 9, 'k': 9, 'b': 3, 'a': 4}]
T = [{'_id': 1, 'k': 1, 'old': 1, 'b': 7}, {'_id': 3, 'k': 3, 'old': 1}]
U = [[('k', 1)], {'unique': True}]
CASES = []
def plain(x):
    """What differs from one run to the next, made the same."""
    if isinstance(x, bson.ObjectId): return 'ID'
    if isinstance(x, Timestamp) and x.time: return 'TIME'
    if isinstance(x, dict): return {k: plain(v) for k, v in x.items()}
    return [plain(v) for v in x] if isinstance(x, list) else x
def go(m, src=SRC, t=None, idx=(), pre=(), stage='$merge', coll='s', on='t', other=False, **k):
    def case(d):
        c = d.client; e = c[d.name + '2']
        for x in (d, e):
            for n in x.list_collection_names(): x.drop_collection(n)
        d.s.insert_many([dict(x) for x in src]) if src else d.create_collection('s')
        if t: d.t.insert_many([dict(x) for x in t])
        for i in idx: d.t.create_index(i[0], **i[1])
        try:
            r = d.command(SON([('aggregate', coll), ('pipeline', list(pre) + [{stage: m}]), *{'cursor': {}, **k}.items()])); r = (r['cursor']['firstBatch'], r['cursor']['id'] == 0) if 'cursor' in r else 'explained'
        except pymongo.errors.OperationFailure as x: r = [x.code, x.details['errmsg'].split('tmp.agg_out')[0], x.details.get('keyPattern'), x.details.get('keyValue')]
        w = e if other else d
        return [r, plain(sorted(w[on].find(), key=str)), sorted(w.list_collection_names()), sorted(w[on].index_information())]
    case.__name__ = str((stage, m, pre, k))[:300]
    CASES.append(case)
def O(m, **k): go(m, stage='$out', **k)
M = go
for m in ('merge','replace','keepExisting','fail',[{'$set':{'x':'$$new.a'}}],[{'$unset':'old'},{'$replaceWith':{'z':1}}]): go({'into':'t','whenMatched':m},t=T)
for m in ('merge','replace','keepExisting','fail',[{'$set':{'x':'$$new.a'}}]):
    go({'into':'t','on':'k','whenMatched':m},t=T,idx=[U])
    go({'into':'t','on':'k','whenMatched':m},t=[{'_id':71,'k':1,'old':1},{'_id':73,'k':3}],idx=[U],pre=[{'$unset':'_id'},{'$sort':{'k':1}}])
go({'into':'t','on':'k'},t=T,idx=[U],pre=[{'$unset':'k'}])
go({'into':'t','on':'k'},t=T,idx=[U],pre=[{'$set':{'k':None}}])
go({'into':'t','on':'k'},t=T,idx=[U],pre=[{'$set':{'k':[1]}}])
go({'into':'t','on':'k.a'},t=T[:1],idx=[[[('k.a',1)],{'unique':True}]],pre=[{'$set':{'k':[{'a':1}]}}])
go({'into':'t','on':'k.a'},t=T[:1],idx=[[[('k.a',1)],{'unique':True}]],pre=[{'$set':{'k':{'a':'$_id'}}}])
go('t',pre=[{'$unset':'_id'}]); go('t',src=[]); go({'into':{'db':'t_writes2','coll':'t'}},other=True); go({'into':{'coll':'t'}})
go('t',pre=[{'$match':{'a':99}}]); go('s',on='s',pre=[{'$set':{'n':1}}]); go('t',coll='none',t=T)
go('t',pre=[{'$replaceWith':{'$setField':{'field':'a.b','input':'$$ROOT','value':1}}}],t=T)
go('t',pre=[{'$replaceWith':{'$setField':{'field':{'$literal':'$ab'},'input':'$$ROOT','value':1}}}],t=T)
go({'into':'t','whenMatched':'replace'},pre=[{'$replaceWith':{'$setField':{'field':{'$literal':'$ab'},'input':'$$ROOT','value':1}}}],t=T)
go({'into':'t','whenMatched':'replace'},pre=[{'$replaceWith':{'$setField':{'field':'a.b','input':'$$ROOT','value':1}}}],t=T)
go({'into':'t','whenMatched':'fail'},pre=[{'$replaceWith':{'$setField':{'field':'a.b','input':'$$ROOT','value':1}}}])
go({'into':'t','whenMatched':'fail'},pre=[{'$replaceWith':{'$setField':{'field':{'$literal':'$ab'},'input':'$$ROOT','value':1}}}])
for w in ('insert','discard','fail'): go({'into':'t','whenNotMatched':w,'whenMatched':[{'$set':{'x':1}}]},t=T)
go({'into':'t','whenNotMatched':'discard'},t=T); go({'into':'t','whenNotMatched':'discard','whenMatched':'replace'},t=T)
go({'into':'t'},t=[{'_id':5,'b':1}],idx=[[[('b',1)],{'unique':True}]])
go({'into':'t','whenMatched':'fail'},t=[{'_id':5,'b':1}],idx=[[[('b',1)],{'unique':True}]])
go({'into':'t','whenMatched':'replace'},t=[{'_id':5,'b':1}],idx=[[[('b',1)],{'unique':True}]])
go({'into':'t','whenMatched':[{'$set':{'b':1}}]},t=T,idx=[[[('b',1)],{'unique':True}]])
go({'into':'t','whenMatched':[{'$set':{'x':'$$q','n':'$$new'}}],'let':{'q':'$k','new':5}},t=T)
go({'into':'t','whenMatched':[{'$set':{'x':'$$q','n':'$$new'}}],'let':{'q':'$k'}},t=T)
go({'into':'t','whenMatched':[{'$set':{'x':'$$q'}}]},t=T,let={'q':5}); go({'into':'t','whenMatched':[{'$set':{'x':'$$q'}}],'let':{'q':'$$q'}},t=T,let={'q':5})
go({'into':'t','whenMatched':[]},t=T)
go({'into':'t','whenMatched':'merge','let':{}},t=T);go({'into':'t','whenMatched':'merge','let':None},t=T)
for i in (None,{'$literal':{'$a':1}},{'$literal':{'a.b':1}},[1],bson.Regex('a')):
  for m in ('merge','fail'): go({'into':'t','whenMatched':m},src=[{'_id':1,'a':1}],pre=[{'$set':{'_id':i}}])
  go('t',src=[{'_id':1,'a':1}],pre=[{'$set':{'_id':i}}],stage='$out')
for x in ({'sparse':True},{'partialFilterExpression':{'k':{'$gt':0}}},{'unique':False},{'collation':{'locale':'en'}},{'hidden':True},{'expireAfterSeconds':100}):
  go({'into':'t','on':'k'},t=T,idx=[[[('k',1)],{'unique':True,**x}]])
go({'into':'t','on':'k'},t=T,idx=[[[('k',1)],{'unique':True,'sparse':True}]],pre=[{'$unset':'k'}])
go({'into':'t','on':['b','k']},t=T,idx=[[[('k',1),('b',-1)],{'unique':True}]]); go({'into':'t','on':['k']},t=T,idx=[[[('k',1),('b',-1)],{'unique':True}]])
go({'into':'t','on':['_id','k']},t=T); go({'into':'t','on':['k','_id']},t=T,idx=[[[('_id',1),('k',1)],{'unique':True}]]); go({'into':'nw','on':['k']},on='nw'); go({'into':'nw','on':['k']},on='nw',src=[])
go({'into':'t','on':'k'},t=T,src=[],idx=[])
go({'into':'t','on':'k'},t=[{'_id':1,'k':[1,2]}],idx=[U])
go({'into':'t','whenMatched':[{'$set':{'x':{'$divide':[1,0]}}}]},t=T); go({'into':'t','whenMatched':[{'$set':{'x':{'$divide':[1,'$zz.a']}}},{'$set':{'x':{'$toInt':'$old'}}},{'$set':{'x':{'$toInt':'abc'}}}]},t=T)
go({'into':'t','whenMatched':[{'$set':{'x':{'$toInt':'$s'}}}]},t=[{'_id':1,'s':'abc'}]); go({'into':'t','let':{'q':{'$toInt':'$z'}},'whenMatched':[{'$set':{'x':'$$q'}}]},t=T)
go({'into':'t','whenMatched':[{'$match':{}}]},t=T,src=[]); go({'into':'t','whenMatched':[{'$set':5}]},t=T,src=[]); go({'into':'t','whenMatched':[{'$nope':5}]},t=T,src=[]);go({'into':'t','whenMatched':[{'$nope':5}]},t=T); go({'into':'t','whenMatched':[{'$set':{'x':'$$no'}}]},t=[{'_id':99}]); go({'into':'t','whenMatched':[{'$set':{'x':'$$q'}}],'let':{'q':'$zzz'}},t=T)
go({'into':'t','whenMatched':[{'$set':{'x':'$$q'}}],'let':{'Q':1}},t=T); go({'into':'t','whenMatched':[{'$set':{'x':'$$q'}}],'let':{'q':'$$nope'}},t=T); go({'into':'t','whenMatched':[{'$set':{'x':'$$new'}}],'let':{'new':'$$ROOT'}},t=T); go({'into':'t','whenMatched':[{'$replaceWith':5}]},t=T);go({'into':'t','whenMatched':[{'$set':{'x':'$$new.k'}},{'$project':{'x':1}}]},t=T)
go('t',pre=[{'$sort':{'k':1}},{'$set':{'x':{'$divide':[1,{'$subtract':['$k',9]}]}}}]); go('t',t=T,stage='$out',pre=[{'$set':{'x':{'$divide':[1,{'$subtract':['$k',9]}]}}}])
for k in ({'readConcern':{'level':x}} for x in ('local','available','majority','linearizable','snapshot','x')): go('t',**k); go('t',stage='$out',**k)
for w in ({'w':1},{'w':0},{'w':2},{'w':'majority'},{'j':True},{'w':'x'},5): go('t',writeConcern=w); go('t',stage='$out',writeConcern=w)
go('t',cursor={'batchSize':0}); go('t',stage='$out',cursor={'batchSize':0}); go('t',explain=True) ; go('t',stage='$out',explain=True)
go('t',bypassDocumentValidation=True); go('t',allowDiskUse=False)
for x in ({'db':'t_writes','coll':'t','timeseries':{}},{'db':'t_writes','coll':'t','timeseries':5},{'db':'t_writes','coll':'t','timeseries':{'timeField':'t'}},{'db':'t_writes','coll':'t','timeseries':{'timeField':'t','x':1}},{'db':'config','coll':'t'},{'db':'a.b','coll':'t'},{'db':'a b','coll':'t'},{'db':'t_writes','coll':'.a'},{'db':'t_writes','coll':'a.'},'.a','a..b','a$b','system.views','system.buckets.x','x'*300): O(x)
O('t',t=T,idx=[[[('k',1)],{'unique':True,'name':'kk'}],[[('old',1)],{'sparse':True}]])
O('t',t=T,src=[]); O('s',on='s',pre=[{'$set':{'n':1}}]); O('t',coll='none',t=T); O('t',coll='none');O({'db':'t_writes2','coll':'t'},other=True)
for x in ('system.views','system.x','.a','a.','a$b','$a','x'*300,{'db':'admin','coll':'t'},{'db':'local','coll':'t'},{'db':'config','coll':'t'},{'db':'a.b','coll':'t'},{'db':'','coll':'t'},{'db':5,'coll':'t'},{'db':None,'coll':'t'},{'db':'t_writes','coll':None},{'db':'t_writes','coll':''},{'db':'t_writes','coll':5},{}): 
    M({'into':x})
    if isinstance(x,str): M(x)
M({'into':'t','on':'_id','whenMatched':None}); M({'into':'t','on':'a.','whenMatched':'merge'}); M({'into':'t','on':['a','a.b']}); M({'into':'t','on':['']}); M({'into':'t','whenNotMatched':None}); M({'into':'t','targetCollectionVersion':1}); M({'into':'t','on':'_id','allowMergeOnNullishValues':True}); M('')
