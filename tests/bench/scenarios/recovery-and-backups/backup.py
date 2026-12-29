"""backup.py N ROUND: mongodump/mongorestore for both, and a copy of the data files: createBackup+cp for KalkiDB, fsyncLock+cp for MongoDB. Everything on one disk, cold cache before each step that reads files."""
from common import *
n,rnd=int(sys.argv[1]),int(sys.argv[2])
def tool(*a):
    t=time.time(); r=sp.run(["taskset","-c","2,3","chroot",B+"/mroot",*a],capture_output=True,text=True); assert r.returncode==0,r.stderr[-800:]; return time.time()-t
def r(**k): rec(test="backup",db=db,n=n,round=rnd,**k)
def check(s): c=s.run({"aggregate":"docs","pipeline":[{"$count":"n"}],"cursor":{},"$db":"bench"})["cursor"]["firstBatch"][0]["n"]; assert c==n,c; ix=[i["name"] for i in s.run({"listIndexes":"docs","$db":"bench"})["cursor"]["firstBatch"]]; assert "i" in ix,ix
for db in dbs(rnd):
    p=pristine(db,n); cp(p,"run"); os.sync(); s=Server(db,"run"); load("read",16,2,2,n)
    for z in ([],["--gzip"]) if n<=1000000 or rnd<=3 else ([],):
        f="/bench/dump"; t=tool("/usr/bin/mongodump","--host","127.0.0.1","--port",str(PORT),"--db","bench","--archive="+f,*z); os.sync(); size=os.path.getsize(D+"/dump")
        e=Server.__new__(Server); s.stop(); rm("back"); cold(); b=Server(db,"back"); u=tool("/usr/bin/mongorestore","--host","127.0.0.1","--port",str(PORT),"--archive="+f,*z); check(b); b.run({"fsync":1,"$db":"admin"}); b.stop(); rm("back"); os.remove(D+"/dump")
        r(way="dump gzip" if z else "dump",backup_s=round(t,3),restore_s=round(u,3),size=size); s=Server(db,"run"); load("read",16,2,2,n)
    # files
    cold(); t=time.time()
    if db=="kalkidb":
        a=s.run({"createBackup":1,"backupDir":D+"/snap","$db":"admin"}); cmd=time.time()-t; t=time.time(); sp.run(["cp","-r",D+"/snap",D+"/copy"],check=True); os.sync(); c=time.time()-t; blocked=0
    else:
        s.run({"fsync":1,"lock":True,"$db":"admin"}); cmd=time.time()-t; t=time.time(); sp.run(["cp","-r",D+"/run",D+"/copy"],check=True); os.sync(); c=time.time()-t; s.run({"fsyncUnlock":1,"$db":"admin"}); blocked=cmd+c
    size=du(D+"/copy"); s.stop(); rm("snap")
    cold(); t=time.time(); cp("copy","back"); os.sync(); b=Server(db,"back",wait=False); b.answer({"find":"docs","filter":{"_id":oid(12345)},"limit":1,"$db":"bench"}); assert b.r["cursor"]["firstBatch"]; u=time.time()-t; check(b); b.stop()
    r(way="files",command_s=round(cmd,4),copy_s=round(c,3),backup_s=round(cmd+c,3),writes_blocked_s=round(blocked,3),restore_s=round(u,3),size=size)
    for x in "back","copy","run": rm(x)
