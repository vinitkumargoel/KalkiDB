import json
R=json.load(open('./many-connections.json'))["results"]
def sig(x): return f"{x:,.0f}" if x>=100 else f"{x:.1f}" if x>=10 else f"{x:.2f}"
def m(d,x,div=1): v=d[x]; return f"{sig(v['median']/div)} ({sig(v['min']/div)} to {sig(v['max']/div)})"
def rows(kind,w): return [(e["connections"],e["servers"]["mongodb"],e["servers"]["kalkidb"],e["servers"].get("kalkidb-2threads")) for e in R if e["kind"]==kind and e["workload"]==w]
P=[]
def p(*a): P.append(" ".join(a))
p("""# Many connections: KalkiDB against MongoDB

Median (min to max) of 3 rounds that took turns on 29 December 2026. Numbers for the website are in `many-connections.json`.

**In short:** From 1 to 7,500 busy connections, KalkiDB answers 2.2 to 11 times as many requests as MongoDB. An idle connection costs it about 2 KB, and MongoDB about 123 KB.
Both get slower with thousands of busy connections. KalkiDB loses on the slowest 1% of reads with 16 or 64 busy connections: about 4 ms against MongoDB's 0.4 and 1.8 ms.

## Work done, every connection busy
""")
for w,t in (("read","Reads by `_id`"),("update","Updates by `_id`"),("insert","Inserts")):
    p(f"### {t}\n\n| Connections | MongoDB, /s | KalkiDB, /s | | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms |\n| ---: | ---: | ---: | ---: | ---: | ---: |")
    for n,a,k,_ in rows("closed",w): p(f"| {n:,} | {m(a,'ops_s')} | {m(k,'ops_s')} | {k['ops_s']['median']/a['ops_s']['median']:.1f}x | {m(a,'p99_us',1e3)} | {m(k,'p99_us',1e3)} |")
    p("")
p("""With thousands of busy connections most of the time is spent waiting in line, so these latencies follow from the speed.

## A fixed load spread over more connections

This is closer to real applications, whose connections mostly rest. Latency counts from the moment a request was due.

| Load | Connections | MongoDB, median ms | KalkiDB, median ms | MongoDB, slowest 1% from, ms | KalkiDB, slowest 1% from, ms | MongoDB, cores used | KalkiDB, cores used |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |""")
for w,t in (("read","7,500 reads/s"),("update","5,000 updates/s")):
    for n,a,k,_ in rows("paced",w): p(f"| {t} | {n:,} | {m(a,'p50_us',1e3)} | {m(k,'p50_us',1e3)} | {m(a,'p99_us',1e3)} | {m(k,'p99_us',1e3)} | {m(a,'server_cpu')} | {m(k,'server_cpu')} |")
p("""
Both kept up with this load on all connections. For the slowest 0.1% of reads the two are about equal here (0.6 to 1.9 ms against 1.5 to 2.2 ms, and the rounds overlap).

## Idle connections

| | MongoDB | KalkiDB |
| --- | ---: | ---: |""")
I={e["connections"]:e["servers"] for e in R if e["kind"]=="idle"}
for n in 1000,7500:
    a,k=I[n]["mongodb"],I[n]["kalkidb"]
    for x,t in (("own_kb_per_conn","own memory for each, KB"),("kernel_kb_per_conn","kernel memory for each, KB"),("idle_cpu","cores used while all are idle"),("opened_per_s","opened a second, with `hello`")):
        f=(lambda d:f"{d[x]['median']:.4f} ({d[x]['min']:.4f} to {d[x]['max']:.4f})") if x=="idle_cpu" else (lambda d:m(d,x))
        p(f"| {n:,} connections: {t} | {f(a)} | {f(k)} |")
c=[e for e in R if e["kind"]=="crowd"][0]["servers"]; a,k=c["mongodb"],c["kalkidb"]; b=[r for r in rows("closed","read") if r[0]==64][0]
p(f"| Reads/s, 64 busy, no idle ones | {m(b[1],'ops_s')} | {m(b[2],'ops_s')} |\n| Reads/s, 64 busy and 7,436 idle | {m(a,'ops_s')} | {m(k,'ops_s')} |")
r=[x for x in rows("closed","read") if x[0]==7500][0]
p(f"| Own memory, 7,500 connections all reading, MB | {m(r[1],'own_kb',1024)} | {m(r[2],'own_kb',1024)} |")
p("""
Idle connections slow neither of them down. MongoDB runs a thread for each connection, KalkiDB a few event loops for all. MongoDB gives about two thirds
of the memory back when connections close; KalkiDB keeps its 5 MB. MongoDB's own memory in the last row includes its cache of the documents, about 750 MB. The kernel memory is what the control group is charged for and probably misses part of the sockets, for both alike.

## Where KalkiDB does worse

- **Slowest 1% of reads with 16 or 64 busy connections:** 4.06 and 4.26 ms, where MongoDB has 0.41 and 1.75 ms. KalkiDB starts 4 event loops also on 2 cores, and probably wait for each other's turn.
  With `--threads 2` it was 0.43 ms with 64 connections. Reported as [issue 156](https://github.com/vinitkumargoel/KalkiDB/issues/156).
- **It loses more of its speed for writes:** from its best to 7,500 connections, updates fall by 26% and inserts by 41%; MongoDB's fall by 9% and 25%. For reads it is 31% against MongoDB's 47%.
  KalkiDB stays 6.6 to 7.0 times as fast at 7,500.
- **One connection:** the lead is smallest there, 2.2x for reads.

## The same with `--threads 2`

| Work | Connections | KalkiDB, default, /s | `--threads 2`, /s | Default, slowest 1% from, ms | `--threads 2`, slowest 1% from, ms |
| --- | ---: | ---: | ---: | ---: | ---: |""")
for w in "read","update":
    for n,_,k,t in rows("closed",w):
        if t: p(f"| {w} | {n:,} | {m(k,'ops_s')} | {m(t,'ops_s')} | {m(k,'p99_us',1e3)} | {m(t,'p99_us',1e3)} |")
p("""
`docs/benchmarks.md` was measured with `--threads 2` (`tests/bench/run.py` sets it) but says that settings are defaults. So its latency can't be put beside the default column here.

## How it was measured

- **Machine:** 4 virtual CPUs of an Intel Xeon at 2.30 GHz, 15 GiB, Linux 6.18. The server had CPUs 0-1 and 8 GB, the generator CPUs 2-3, over loopback. One server ran at a time.
- **Versions:** KalkiDB 0.1.1 at 21a66c9, tuned build. MongoDB 9.0.9 from its Docker image. Both ran in that same image with the same limits.
- **Settings:** defaults, except for KalkiDB's dashboard (off) and MongoDB's log (to a file). No sign-in, no encryption. Writes are `w: 1, j: false`: a power cut may lose the last 100 ms.
- **Data:** 1 million documents of about 290 bytes, new in each round. It fits in memory. Inserts came last, and as they are timed, KalkiDB had inserted several times as many documents.
- **Each figure:** all connections opened and used once, 1 s to warm up, 3 s measured. No reply had an error and no connection failed in the 3 rounds.
- **The generator was not the limit** in the runs with every connection busy: it used at most 1.4 of its 2 cores for reads and writes, while the server used 1.8 to 2.0 of its 2 (with one connection, one request at a time is the limit).
  With an empty command the same generator reached 381,000 a second. In the fixed-load runs it spins on purpose, to send on time.
- **Generator:** `many-connections/conns.c`, which reuses the documents, commands and reply checks of `tests/bench/load.c` but opens all connections before the clock starts. `many.py` runs a round.

## Not measured

- **More than 7,500 connections.** Here a process may open 20,000 files, and MongoDB takes 40% of that as connections: 8,000. That is a limit of this machine, not of MongoDB. KalkiDB would take 16,000.
- **MongoDB's advice on huge pages** (`transparent_hugepage` set to `always`) was not followed; this machine has it off. Its other startup warnings were about running as root and the file limit. `vm.max_map_count` was raised as it advises.
- **Real drivers, sign-in and TLS,** which make opening a connection dearer for both, and a real network.
""")
open('./many-connections.md','w').write("\n".join(P))
