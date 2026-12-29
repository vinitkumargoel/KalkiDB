import json, statistics as S, os, shutil
O="./"; T=os.environ.get("T")
if T: O=T+"/"
names=dict(a="A: half reads, half updates",b="B: 95% reads, 5% updates",c="C: reads only",d="D: 95% reads of the newest, 5% inserts",e="E: 95% short scans, 5% inserts",f="F: half reads, half read-modify-write")
m=lambda v,n=1:dict(median=round(S.median(v),n),min=round(min(v),n),max=round(max(v),n))
def agg(f):
    R=[json.loads(l) for l in open(f"/opt/b/{f}.jsonl")]; out={}
    for w in ["load","first-range",*"abcdef"]:
        out[w]={}
        for d in ("kalkidb","mongodb"):
            r=[x for x in R if x["workload"]==w and x["db"]==d]; o={"rounds":len({x["round"] for x in r})}
            if w=="first-range": o["secs"]=m([x["secs"] for x in r],3)
            else:
                for k,n in (("ops_s",0),("server_cpu",2),("client_cpu",2),("own_mb",1),("cache_mb",0),("disk_mb",0),("stolen",2)):
                    v=[x[k] for x in r if k in x]
                    if v: o[k]=m(v,n)
                if w!="load": o["server_cpu_us_per_op"]=m([x["server_cpu"]/x["ops_s"]*1e6 for x in r],1)
                o["latency_us"]={p:{q:m([x["ops"][p][q] for x in r],0) for q in ("avg_us","p50_us","p95_us","p99_us","p999_us")} for p in r[0]["ops"]}
                o["errors_max"]=max(x["errors"] for x in r)
            out[w][d]=o
        k=out[w]
        if w not in("first-range",): k["kalkidb_times_mongodb"]=round(k["kalkidb"]["ops_s"]["median"]/k["mongodb"]["ops_s"]["median"],2)
    return out
res={x:agg(f) for x,f in (("server_1_core","one"),("server_2_cores","two"),("fixed_rate","fixed"))}
meta=json.load(open("/opt/b/meta.json"))
json.dump({**meta,"workloads":names,"results":res},open(O+"ycsb.json","w"),indent=1)
def rng(x,f="{:,.0f}"): return f.format(x["median"])+" ("+f.format(x["min"])+" to "+f.format(x["max"])+")"
MAIN=dict(a="read",b="read",c="read",d="read",e="scan",f="read_modify_write")
L=[]
def speed(s):
    L.extend(["| Workload | MongoDB, ops/s | KalkiDB, ops/s | KalkiDB is | p99 MongoDB | p99 KalkiDB | server CPU per op, MongoDB | KalkiDB | client CPU used with MongoDB | with KalkiDB |","| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"])
    for w in "abcdef":
        r=res[s][w]; k,g=r["kalkidb"],r["mongodb"]; p=MAIN[w]
        L.append(f"| {names[w]} | {rng(g['ops_s'])} | {rng(k['ops_s'])} | {r['kalkidb_times_mongodb']:.1f}x | {g['latency_us'][p]['p99_us']['median']/1000:.1f} ms | {k['latency_us'][p]['p99_us']['median']/1000:.1f} ms | {g['server_cpu_us_per_op']['median']:.0f} µs | {k['server_cpu_us_per_op']['median']:.0f} µs | {g['client_cpu']['median']:.1f} | {k['client_cpu']['median']:.1f} |")
    r=res[s]["load"]; L.append(f"| Loading 1M documents, one by one | {rng(r['mongodb']['ops_s'])} | {rng(r['kalkidb']['ops_s'])} | {r['kalkidb_times_mongodb']:.1f}x | {r['mongodb']['latency_us']['insert']['p99_us']['median']/1000:.1f} ms | {r['kalkidb']['latency_us']['insert']['p99_us']['median']/1000:.1f} ms | | | | |"); L.append("")
L.append("## Server on 1 core, client on 3\n"); speed("server_1_core")
L.append("## Server on 2 cores, client on 2\n"); speed("server_2_cores")
L.append("## Latency at the same load (server on 2 cores, client on 2)\n\n10,000 operations a second, 2,000 in E.\n\n| Workload | Request | p50 MongoDB | p50 KalkiDB | p99 MongoDB | p99 KalkiDB | p99.9 MongoDB | p99.9 KalkiDB | server cores MongoDB | KalkiDB |\n| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
ms=lambda x:f"{x['median']/1000:.2f} ms"; mr=lambda x:f"{x['median']/1000:.2f} ms ({x['min']/1000:.1f} to {x['max']/1000:.1f})"
for w in "abcdef":
    r=res["fixed_rate"][w]; k,g=r["kalkidb"],r["mongodb"]
    for p in g["latency_us"]:
        a,b=g["latency_us"][p],k["latency_us"][p]; L.append(f"| {w.upper()} | {p.replace('_',' ')} | {ms(a['p50_us'])} | {ms(b['p50_us'])} | {mr(a['p99_us'])} | {mr(b['p99_us'])} | {ms(a['p999_us'])} | {ms(b['p999_us'])} | {g['server_cpu']['median']:.2f} | {k['server_cpu']['median']:.2f} |")
L.append("\n## Memory and disk (server on 2 cores, at full speed)\n\n| After | own memory MongoDB | KalkiDB | file cache MongoDB | KalkiDB | disk MongoDB | KalkiDB |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
for w in ["load",*"abfde"]:
    r=res["server_2_cores"][w]; g,k=r["mongodb"],r["kalkidb"]; L.append(f"| {names.get(w,'Loading')} | {g['own_mb']['median']:,.0f} MB | {k['own_mb']['median']:,.0f} MB | {g['cache_mb']['median']:,.0f} MB | {k['cache_mb']['median']:,.0f} MB | {g['disk_mb']['median']:,.0f} MB | {k['disk_mb']['median']:,.0f} MB |")
f=res["server_2_cores"]["first-range"]; L.append(f"\nFirst range query on `_id` after loading: MongoDB {f['mongodb']['secs']['median']*1000:.0f} ms, KalkiDB {f['kalkidb']['secs']['median']*1000:,.0f} ms.")
t="\n".join(L); intro="/opt/b/intro.md"
open(O+"ycsb.md","w").write((open(intro).read() if os.path.exists(intro) else "")+t+"\n"); print(t)
