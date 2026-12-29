"""What a $lookup keeps of a pipeline that finds the same for every document, while everything that it reads changes between the batches:
collections, views, views under views, unions, joins inside, drops, renames, and the own writes of a transaction. Each batch must show the
newest state, and what is different each time ($rand, $sample, scripts) must stay so.
python3 tests/answers/joinstate.py <port>"""
import sys
import pymongo

p=int(sys.argv[1]); c=pymongo.MongoClient("127.0.0.1",p,directConnection=True); c.drop_database("kept"); d=c.kept
bad=0
def check(what, ok, *more):
    global bad
    if not ok: bad+=1
    if not ok: print("WRONG", what, *more)
def two(pipe, change, coll="t", **kw):
    cu=d[coll].aggregate(pipe,batchSize=5,**kw); a=[next(cu) for _ in range(5)]; change(); b=list(cu); return a,b
d.t.insert_many([{"_id":i,"k":i%3} for i in range(600)])
def reset():
    for x in ("f","v","w","g","h"): d.drop_collection(x)
    d.f.insert_many([{"_id":i,"k":i%3} for i in range(30)]); d.g.insert_many([{"_id":100+i,"k":i%3} for i in range(10)])
    d.command("create","v",viewOn="f",pipeline=[{"$match":{"k":1}}])
    d.command("create","w",viewOn="v",pipeline=[{"$project":{"k":1}}])
cnt=[{"$count":"n"}]
n=lambda r:[x["j"][0]["n"] if x["j"] else 0 for x in r]
L=lambda f,pl=cnt:[{"$lookup":{"from":f,"pipeline":pl,"as":"j"}}]
U=[{"$unwind":"$j"},{"$project":{"j":["$j"]}}]
for tail in ([],U):
    for name,frm,pl,ch,first,then in [
        ("insert","f",cnt,lambda:d.f.insert_one({"k":5}),30,31),
        ("view changed","v",cnt,lambda:d.command("collMod","v",viewOn="f",pipeline=[]),10,30),
        ("view under a view changed","w",cnt,lambda:d.command("collMod","v",viewOn="g",pipeline=[]),10,10),
        ("view on another","v",cnt,lambda:d.command("collMod","v",viewOn="g",pipeline=[]),10,10),
        ("dropped","f",[{"$group":{"_id":None,"n":{"$sum":1}}},{"$unionWith":{"coll":"g","pipeline":cnt}},{"$group":{"_id":None,"n":{"$sum":"$n"}}}],lambda:d.f.drop(),40,10),
        ("created","h",[{"$unionWith":"g"}]+cnt,lambda:d.h.insert_many([{},{}]),10,12),
        ("union changed","f",[{"$unionWith":{"coll":"g","pipeline":[{"$match":{"k":0}}]}}]+cnt,lambda:d.g.delete_many({}),34,30),
        ("deep lookup changed","f",[{"$limit":1},{"$lookup":{"from":"g","pipeline":cnt,"as":"q"}},{"$unwind":"$q"},{"$project":{"n":"$q.n"}}],lambda:d.g.insert_one({}),10,11),
        ("deep join changed","f",[{"$limit":1},{"$lookup":{"from":"g","localField":"k","foreignField":"k","as":"q"}},{"$project":{"n":{"$size":"$q"}}}],lambda:d.g.insert_one({"k":0}),4,5),
        ("graph changed","f",[{"$limit":1},{"$graphLookup":{"from":"g","startWith":0,"connectFromField":"zz","connectToField":"k","as":"q"}},{"$project":{"n":{"$size":"$q"}}}],lambda:d.g.insert_one({"k":0}),4,5),
        ("facet changed","f",[{"$limit":1},{"$facet":{"a":[{"$lookup":{"from":"g","pipeline":cnt,"as":"q"}}]}},{"$project":{"n":{"$first":{"$first":"$a.q.n"}}}}],lambda:d.g.insert_one({"k":0}),10,11),
        ("renamed over","f",cnt,lambda:d.g.rename("f",dropTarget=True),30,10),
    ]:
        reset()
        try: a,b=two(L(frm,pl)+tail,ch); a,b=n(a),n(b)
        except Exception as e: check(name,False,str(e)[:200]); continue
        check(name+(" unwind" if tail else ""), set(a)=={first} and set(b[-300:])=={then}, set(a),set(b), b[:10])
reset()
# what varies
for what,pl in [("$rand",[{"$limit":1},{"$project":{"_id":0,"n":{"$rand":{}}}}]),("$sample",[{"$sample":{"size":1}},{"$project":{"_id":0,"n":"$_id"}}]),("$sampleRate",[{"$match":{"$sampleRate":.5}},{"$count":"n"}]),
    ("$function",[{"$limit":1},{"$project":{"_id":0,"n":{"$function":{"body":"function(){return Math.random()}","args":[],"lang":"js"}}}}]),("$rand in a filter",[{"$match":{"$expr":{"$lt":[{"$rand":{}},.5]}}},{"$count":"n"}]),
    ("$rand in a deep one",[{"$limit":1},{"$lookup":{"from":"g","pipeline":[{"$limit":1},{"$project":{"_id":0,"n":{"$rand":{}}}}],"as":"q"}},{"$project":{"n":{"$first":"$q.n"}}}]),
    ("$rand in $facet",[{"$facet":{"a":[{"$limit":1},{"$project":{"_id":0,"n":{"$rand":{}}}}]}},{"$project":{"n":{"$first":"$a.n"}}}]),("$rand in union",[{"$limit":0+1},{"$project":{"n":"x"}},{"$unionWith":{"coll":"g","pipeline":[{"$limit":1},{"$project":{"_id":0,"n":{"$rand":{}}}}]}},{"$sort":{"n":1}}]),
    ("$createObjectId",[{"$limit":1},{"$project":{"n":{"$createObjectId":{}}}}]),
    ("$bucketAuto of $rand",[{"$bucketAuto":{"groupBy":{"$rand":{}},"buckets":1}},{"$project":{"n":"$_id.min"}}]),("$accumulator",[{"$group":{"_id":None,"n":{"$accumulator":{"init":"function(){return Math.random()}","accumulate":"function(s){return s}","accumulateArgs":[],"merge":"function(a,b){return a}","lang":"js"}}}}]),
    ("$where",[{"$match":{"$expr":{"$function":{"body":"function(){return Math.random()<.5}","args":[],"lang":"js"}}}},{"$count":"n"}]),("$setWindowFields by $rand",[{"$setWindowFields":{"sortBy":{"_id":1},"output":{"r":{"$sum":{"$rand":{}}}}}},{"$limit":1},{"$project":{"n":"$r"}}])]:
    try: r=n(d.t.aggregate(L("f",pl))); r2=[x["j"][0]["n"] for x in d.t.aggregate(L("f",pl)+U)]
    except Exception as e: check(what,False,str(e)[:200]); continue
    check(what,len(set(r))>3 and len(set(r2))>3,len(set(r)),len(set(r2)))
d.big.insert_many([{"_id":i,"k":i%3} for i in range(40000)])
r=[x["j"][0]["n"] for x in d.t.aggregate([{"$limit":12}]+L("big",[{"$match":{"$expr":{"$lt":[{"$rand":{}},.5]}}},{"$group":{"_id":None,"n":{"$sum":1}}}]))]
check("$rand by several threads",len(set(r))>6,r)
# inner variables
r=[(x["_id"],x["j"][0]["q"]) for x in d.t.aggregate([{"$limit":50},{"$lookup":{"from":"f","let":{"v":"$_id"},"pipeline":[{"$limit":2},{"$lookup":{"from":"g","pipeline":[{"$limit":1},{"$project":{"_id":0,"z":"$$v"}}],"as":"q"}}],"as":"j"}}])]
check("outer variable deep",all(q==[{"z":i}] for i,q in r),r[:4])
if "setName" in c.admin.command("hello"):
    for ch,want in [(lambda s:d.f.insert_one({"k":1},session=s),31),(lambda s:d.f.delete_one({"_id":3},session=s),29),(lambda s:d.f.update_one({"_id":3},{"$set":{"k":9}},session=s),30)]:
        for pre in (0,1):
            reset()
            with c.start_session() as s, s.start_transaction():
                if pre: d.f.update_one({"_id":4},{"$set":{"z":1}},session=s)
                a,b=two(L("f"),lambda:ch(s),session=s)
                check("own write in a transaction between batches",set(n(a))=={30} and set(n(b)[-300:])=={want},set(n(a)),set(n(b)))
                a,b=two([{"$lookup":{"from":"f","localField":"k","foreignField":"k","as":"j"}},{"$project":{"k":1,"n":{"$size":"$j"}}}],lambda:(ch(s),ch(s)) if want!=31 else ch(s),session=s)
                fresh={x["_id"]:x["n"] for x in d.t.aggregate([{"$lookup":{"from":"f","localField":"k","foreignField":"k","as":"j"}},{"$project":{"n":{"$size":"$j"}}}],session=s)}
                check("same with a table",all(fresh[x["_id"]]==x["n"] for x in b[-300:]))
                s.abort_transaction()
    reset()
    with c.start_session(snapshot=True) as s:
        a,b=two(L("f"),lambda:(d.f.insert_many([{} for _ in range(5)]),d.f.delete_one({"_id":1})),session=s)
        check("snapshot",set(n(a+b))=={30},set(n(a)),set(n(b)))
c.drop_database("kept")
print("FAILED" if bad else "OK")
sys.exit(bool(bad))
