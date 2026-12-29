from bench import *
import statistics as st
OLD=H+"/old/target/release/sandpiperdb"; NEW=H+"/new-target/release/kalkidb"; E={"LD_PRELOAD":H+"/nostat.so"}
V=[("old-plain",OLD,None),("new-plain",NEW,None),("new-plain, statx without times",NEW,E),("tuned",OURS,None),("tuned, statx without times",OURS,E)]
R={}
for r in range(1,4):
    for n,b,e in V[::1 if r%2 else -1]:
        x=cell(b,"insert","j",False,1,1,env=e,name=n,rnd=r); open("why.jsonl","a").write(json.dumps(x)+"\n"); R.setdefault(n,[]).append((x["ops_s"],round(x["disk_writes"]/x["syncs"],2)))
for n in R: print(n,sorted(R[n]))
