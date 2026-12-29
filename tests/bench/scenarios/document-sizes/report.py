import json, statistics as st, sys
R=[json.loads(l) for l in open("results.jsonl")]; Z=[json.loads(l) for l in open("compressed.jsonl")]; O=sys.argv[1]
W={"load":"Bulk load, 4 connections","insert-16":"Insert, 16 connections","insert-1":"Insert, 1 connection","read-16":"Read by id, 16 connections","read-1":"Read by id, 1 connection","field-16":"Read one field by id, 16 connections","field-1":"Read one field by id, 1 connection","update-16":"Update one number, 16 connections","update-1":"Update one number, 1 connection"}
cases=list(dict.fromkeys(r["case"] for r in R)); S=("kalkidb","mongodb")
def s(c,srv,f):
    v=[f(r) for r in R if r["case"]==c and r["server"]==srv]; d=lambda x: round(x,1 if x>=10 else 3); return {"median":d(st.median(v)),"min":d(min(v)),"max":d(max(v)),"runs":len(v)}
def row(c,f,better):
    a,b=(s(c,x,f) for x in S); r=a["median"]/b["median"] if better=="higher" else b["median"]/a["median"]
    return {"kalkidb":a,"mongodb":b,"kalkidb_times_better":float(f"{r:.3g}")}
F={"memory_loaded_mb":("Own memory, documents loaded",lambda r:r["loaded"]["own"]),"memory_after_reads_mb":("Own memory, after the reads",lambda r:r["read"]["own"]),"memory_peak_mb":("Own memory, highest in the round",lambda r:max(r[w]["peak_own_mb"] for w in W)),
 "disk_loaded_mb":("Disk, documents loaded",lambda r:r["loaded"]["disk"]["all"]),"disk_loaded_without_journal_mb":("Disk, documents loaded, without MongoDB's journal",lambda r:r["loaded"]["disk"]["without_journal"]),"disk_after_updates_mb":("Disk, after the updates",lambda r:r["updated"]["disk"]["all"])}
errs=sum(r[w]["errs"] for r in R for w in W); assert errs==0 and all(len([r for r in R if r["case"]==c and r["server"]==x])==3 for c in cases for x in S)
J={"date":"2026-12-29","scenario":"document sizes","versions":{"kalkidb":"0.1.1, main at 21a66c9, tuned build (tools/tuned.sh)","mongodb":R[1]["version"] if R[1]["server"]=="mongodb" else R[0]["version"]},
"machine":{"cpu":"Intel Xeon at 2.30 GHz (shared virtual machine), 4 cores","memory_gib":15,"disk":"virtual disk, ext4, 1.6 GB/s sequential write","kernel":"6.18.44"},
"settings":{"server_cpus":2,"client_cpus":2,"server_memory_limit_gb":4,"options":"defaults for both; no users, no encryption","write_concern":"w: 1, j: false","rounds":3,"order":"in turns: KalkiDB first in rounds 1 and 3, MongoDB first in round 2; a new empty server for each case","seconds":"2 with 16 connections (5 for inserts and updates from 100 KB on), 1.5 with one"},
"failed_requests":errs,
"cases":{c:{"content":c.split("-")[0],"shape":c.split("-")[1],"size":c.split("-")[2],"documents":json.loads(json.dumps(__import__("gen").COUNT[c.split("-")[2]])),
  "speed_per_second":{w:{"name":n,**row(c,lambda r:r[w]["ops_s"],"higher")} for w,n in W.items()},
  "p50_ms":{w:row(c,lambda r:r[w]["p50_us"]/1000,"lower") for w in W},"p99_ms":{w:row(c,lambda r:r[w]["p99_us"]/1000,"lower") for w in W},
  "written_to_disk_kb_per_operation":{w:row(c,lambda r:r[w]["written_mb"]*1000/r[w]["ops"],"lower") for w in W if "read" not in w and "field" not in w},
  **{k:{"name":n,**row(c,f,"lower")} for k,(n,f) in F.items()}} for c in cases},
"compressed":{"note":"One run each. KalkiDB with --compress on btrfs, which compresses only full files of 64 MB, so the newest 64 MB stay as they are; MongoDB with zstd on ext4. MB.","cases":{c:{x["server"]:{k:v for k,v in x.items() if k not in("case","server")} for x in Z if x["case"]==c} for c in dict.fromkeys(z["case"] for z in Z)}},
"issues":["https://github.com/vinitkumargoel/KalkiDB/issues/157","https://github.com/vinitkumargoel/KalkiDB/issues/156"]}
json.dump(J,open(O+"/document-sizes.json","w"),indent=1)
n=lambda x:f"{x:,.0f}" if x>=100 else f"{x:.1f}" if x>=10 else f"{x:.2f}"
q=lambda d:f"{n(d['median'])} ({n(d['min'])} to {n(d['max'])})"
label={"text-flat":"Text, flat","text-nested":"Text, 10 levels deep","random-flat":"Random bytes, flat","text-deep":"Text, 80 levels deep"}
def table(get,unit,head="KalkiDB is",cs=cases):
    o=[f"| Documents | Size | KalkiDB, {unit} | MongoDB, {unit} | {head} |","| --- | ---: | ---: | ---: | ---: |"]
    for c in cs:
        a,b,z=c.split("-"); d=get(J["cases"][c]); o.append(f"| {label[a+'-'+b]} | {z} | {q(d['kalkidb'])} | {q(d['mongodb'])} | {d['kalkidb_times_better']:.2f}x |")
    return "\n".join(o)
m=open("head.md").read()
for w,name in W.items(): m+=f"\n### {name}\n\n{table(lambda c:c['speed_per_second'][w],'/s')}\n"
m+="\n## Slowest 1% of reads by id, 16 connections\n\n"+table(lambda c:c["p99_ms"]["read-16"],"ms","KalkiDB is better by")+"\n"
m+="\n## Written to disk for each update, 16 connections\n\nKB, with everything flushed at the end.\n\n"+table(lambda c:c["written_to_disk_kb_per_operation"]["update-16"],"KB","KalkiDB is better by")+"\n"
m+="\n## Memory\n\nThe program's own memory, without the system's file cache.\n"
for k in ("memory_after_reads_mb","memory_peak_mb"): m+=f"\n### {F[k][0]}\n\n{table(lambda c:c[k],'MB','KalkiDB is better by')}\n"
m+="\n## Disk\n"
for k in ("disk_loaded_mb","disk_loaded_without_journal_mb","disk_after_updates_mb"): m+=f"\n### {F[k][0]}\n\n{table(lambda c:c[k],'MB','KalkiDB is better by')}\n"
m+="\n### With compression turned on, documents loaded\n\nOne run each: KalkiDB with `--compress` on btrfs, MongoDB with zstd. KalkiDB compresses only full files of 64 MB, so the newest 64 MB or less are not compressed; with more data the share of those gets small.\n\n| Documents | Size | KalkiDB, MB | MongoDB, MB | MongoDB without its journal, MB |\n| --- | ---: | ---: | ---: | ---: |\n"
for c,d in J["compressed"]["cases"].items(): a,b,z=c.split("-"); m+=f"| {label[a+'-'+b]} | {z} | {n(d['kalkidb']['disk_all'])} | {n(d['mongodb']['disk_all'])} | {n(d['mongodb']['disk_without_journal'])} |\n"
open(O+"/document-sizes.md","w").write(m)
