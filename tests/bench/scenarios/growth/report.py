"""Medians, min and max of results.jsonl as growth.json and growth.md"""
import json, statistics as st, collections
W="/home/user/w/"; R=[json.loads(l) for l in open(W+"results.jsonl")]
G=collections.defaultdict(lambda: collections.defaultdict(list))
def add(k,m,v):
    if v is not None: G[k][m].append(v)
for x in R:
    k=(x["n"],x["work"],x["db"])
    if "failed" in x or x.get("errs"): print("PROBLEM",x)
    for m,v in x.items():
        if m in("n","work","db","round"): continue
        if m=="files": [add(k,"files_"+a+"_mb",b) for a,b in v.items()]; add(k,"files_total_mb",round(sum(v.values()),1)); add(k,"files_without_log_mb",round(sum(b for a,b in v.items() if a!="log"),1))
        elif m=="index_sizes": [add(k,"index_"+("id" if a=="_id_" else "group_created")+"_mb",round(b/1e6,1)) for a,b in v.items()]; add(k,"index_total_mb",round(sum(v.values())/1e6,1))
        elif isinstance(v,(int,float)): add(k,m,v)
def s(v): return dict(median=round(st.median(v),3),min=min(v),max=max(v),rounds=len(v))
T=collections.OrderedDict()
for (n,w,db),ms in G.items(): T.setdefault(str(n),{}).setdefault(w,{})[db]={m:s(v) for m,v in ms.items()}
json.dump(T,open(W+"summary.json","w"),indent=1)
N=sorted(map(int,T)); f=lambda v:(f"{v:,.0f}" if v>=100 else f"{v:.3g}")
def table(w,m,better="high",unit=""):
    print(f"\n{w} {m}")
    for n in N:
        a=T[str(n)].get(w,{}); k,g=a.get("kalkidb",{}).get(m),a.get("mongodb",{}).get(m)
        if not(k and g): print(n,"missing"); continue
        r=k["median"]/g["median"] if better=="high" else g["median"]/k["median"]
        print(f"{n:>11,} | K {f(k['median'])} ({f(k['min'])}-{f(k['max'])}) | M {f(g['median'])} ({f(g['min'])}-{f(g['max'])}) | {r:.2f}x r{k['rounds']}/{g['rounds']}")
if __name__=="__main__":
    for w in "import read-64 read-1 readhot-64 query-16 page-16 page-1 update-64 insert-64 insert-1 read-after-start".split(): table(w,"ops_s"); table(w,"p99_us","low")
    for w,m in ("index","secs"),("start","secs"),("size","own"),("end","own"),("size","index_total_mb"),("size","files_total_mb"),("size","files_without_log_mb"): table(w,m,"low")
