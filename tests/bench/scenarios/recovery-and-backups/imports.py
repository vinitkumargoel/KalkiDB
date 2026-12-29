"""imports.py ROUND: 1M documents into an empty server: batches of 500 over 8 connections (tests/bench/load.c), and mongoimport from a JSON file."""
from shared import *
rnd=int(sys.argv[1]); n=1000000; J=D+"/docs.json"
def tool(*a):
    t=time.time(); r=sp.run(["taskset","-c","2,3","chroot",B+"/mroot",*a],capture_output=True,text=True); assert r.returncode==0,r.stderr[-800:]; return time.time()-t
if not os.path.exists(J):
    p=pristine("kalkidb",n); s=Server("kalkidb",p); tool("/usr/bin/mongoexport","--host","127.0.0.1","--port",str(PORT),"-d","bench","-c","docs","-o","/bench/docs.json"); s.stop()
open(J,"rb").read()
for db in dbs(rnd):
    for way in "batches","batches, index first","mongoimport","mongoimport, 4 workers":
        rm("run"); s=Server(db,"run"); time.sleep(1)
        if "index first" in way: s.run(INDEX)
        if way.startswith("batches"): x=load("load",8,2,0,n); secs=x["secs"]
        else: secs=tool("/usr/bin/mongoimport","--host","127.0.0.1","--port",str(PORT),"-d","bench","-c","docs","--file","/bench/docs.json",*(["--numInsertionWorkers","4"] if "4" in way else []))
        t=time.time(); s.run({"fsync":1,"$db":"admin"}); f=time.time()-t; c=s.run({"count":"docs","$db":"bench"})["n"]; assert c==n,c
        rec(test="import",db=db,n=n,round=rnd,way=way,secs=round(secs,3),docs_s=round(n/secs),then_fsync_s=round(f,3)); s.stop(); rm("run"); os.sync()
