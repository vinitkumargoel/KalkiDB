import subprocess as sp, time, shutil, os, pymongo
W="/home/user/w"; P=27100; IMG="mongo:9.0.9"; MEM="8g"
def sh(*c,ok=True):
    r=sp.run(c,capture_output=True,text=True); assert r.returncode==0 or not ok,(c,r.stderr); return r.stdout.strip()
def stop(): sh("docker","rm","-f","lat",ok=False)
def start(name):
    stop(); d=f"{W}/data"; shutil.rmtree(d,ignore_errors=True); os.makedirs(d); os.sync()
    cmd=["mongod"] if name=="mongodb" else ["/kalkidb"]
    sh("docker","run","-d","--name","lat","--network","host","--cpuset-cpus","0,1","--memory",MEM,"--memory-swap",MEM,"--user","root","-v",f"{d}:/data/db","-v",f"{W}/kalkidb:/kalkidb:ro","--entrypoint",cmd[0],IMG,*cmd[1:],"--dbpath","/data/db","--port",str(P),"--bind_ip","127.0.0.1")
    while True:
        try: c=pymongo.MongoClient("127.0.0.1",P,directConnection=True,serverSelectionTimeoutMS=300); c.admin.command("ping"); return c
        except pymongo.errors.PyMongoError: time.sleep(.1)
def load(): return sh("taskset","-c","2,3",f"{W}/load",str(P),"load","8","2","0","1000000")
