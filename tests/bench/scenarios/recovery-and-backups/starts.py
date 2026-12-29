"""starts.py N ROUND KILLAT: time to first answer. Clean stop and kill at the KILLAT-th confirmed write, warm and cold file cache."""
from common import *
n,rnd,killat=int(sys.argv[1]),int(sys.argv[2]),int(sys.argv[3])
def first(db,name,kind,cache,want=None,**k):
    s=Server(db,name,wait=False); a=s.answer({"find":"docs","filter":{"_id":oid(12345)},"limit":1,"$db":"bench"}); assert s.r["cursor"]["firstBatch"]
    s.run({"insert":"first","documents":[{"a":1}],"$db":"bench"}); w=time.time()-s.t
    if want: c=s.run({"count":"docs","$db":"bench"})["n"]; ex=s.run({"aggregate":"docs","pipeline":[{"$count":"n"}],"cursor":{},"$db":"bench"})["cursor"]["firstBatch"][0]["n"]; k.update(expected_at_least=want,found=ex,found_fast=c)
    rec(test="start",db=db,n=n,round=rnd,kind=kind,cache=cache,first_read_s=round(a,4),first_write_s=round(w,4),**k); return s
for db in dbs(rnd):
    p=pristine(db,n); cp(p,"run"); s=first(db,"run","clean","warm"); t=s.stop(); cold(); s=first(db,"run","clean","cold",stop_s=round(t,3))
    load("read",16,2,2,n); s.run({"fsync":1,"$db":"admin"})
    pid=int(sp.run(["pgrep","-P",str(s.p.pid)],capture_output=True,text=True).stdout or s.p.pid)
    x=load("write",64,2,300,n,KILLAT=killat,KILLPID=pid); s.p.wait()
    size=du(D+"/run"); cp("run","run2"); os.sync()
    s=first(db,"run","kill","warm",want=n+x["inserts"],writes=x["ops"],writes_per_s=x["ops_s"],secs=x["secs"],disk=size); s.stop(); cold()
    s=first(db,"run2","kill","cold",want=n+x["inserts"]); s.stop(); rm("run"); rm("run2")
