"""Checks the Docker image as docs/docker.md says to run it: rights, sign-in, health, stops, kills, TLS, backups and a replica set of one.
usage: image.py <image>     (needs docker and pymongo; takes about a minute)"""
import datetime, json, os, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import OperationFailure

image, tag = sys.argv[1], f"spimage{os.getpid()}"
HARD = ["--read-only", "--tmpfs", "/tmp", "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--memory", "512m"]
work = tempfile.mkdtemp(prefix="image")
os.chmod(work, 0o755)
names, volumes, bad = set(), set(), []

def docker(*a, ok=True):
    r = subprocess.run(["docker", *a], capture_output=True, text=True)
    if ok and r.returncode: raise RuntimeError(f"docker {' '.join(a)}: {r.stderr}")
    return r
def check(what, good, more=""):
    print(("ok    " if good else "WRONG ") + what + (f": {more}" if more and not good else ""), flush=True)
    if not good: bad.append(what)
def run(name, *args, opts=(), volume=None):
    """Starts a container with the image's own settings and gives back its name and port."""
    name, volume = f"{tag}-{name}", f"{tag}-{volume or name}"
    names.add(name); volumes.add(volume)
    docker("rm", "-f", name, ok=False)
    docker("run", "-d", "--name", name, *HARD, "-p", "127.0.0.1::27017", "-p", "127.0.0.1::28017", "-v", f"{volume}:/data", *opts, image, *args)
    return name, port(name)
def port(name, inner=27017):
    return int(docker("port", name, str(inner)).stdout.split(":")[-1])
def client(p, **o):
    return pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=15000, **{"username": "admin", "password": "s3cret", **o})
def state(name):
    return json.loads(docker("inspect", name).stdout)[0]["State"]
def until(good, secs):
    end = time.time() + secs
    while time.time() < end:
        if good(): return True
        time.sleep(0.2)
    return False
def file(name, text):
    p = f"{work}/{name}"
    open(p, "w").write(text)
    os.chmod(p, 0o644)
    return p

def alone():
    password = file("password", "s3cret\n")
    root = ["-e", "SANDPIPERDB_ROOT_USERNAME=admin", "-e", "SANDPIPERDB_ROOT_PASSWORD_FILE=/run/secrets/db", "-v", f"{password}:/run/secrets/db:ro"]
    name, p = run("one", "--dashboard", "0.0.0.0:28017", opts=root)
    db = client(p)
    db.shop.birds.insert_many([{"_id": i, "text": "x" * 100} for i in range(20000)])
    check("the first user can sign in and write", db.shop.birds.count_documents({}) == 20000)
    for what, o in [("nobody gets in without a password", dict(username=None, password=None)), ("nor with a wrong one", dict(password="no"))]:
        try: client(p, **o).shop.birds.find_one(); check(what, False)
        except OperationFailure as e: check(what, e.code in (13, 18), e)
    page = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", f"http://127.0.0.1:{port(name, 28017)}/"], capture_output=True, text=True).stdout
    check("the dashboard answers", page == "200", page)
    zone = list(db.shop.aggregate([{"$documents": [{}]}, {"$project": {"h": {"$hour": {"date": datetime.datetime(2026, 7, 1), "timezone": "Asia/Kolkata"}}}}]))
    check("time zones are there", zone[0]["h"] == 5, zone)
    check("the container's memory limit is seen", db.admin.command("hostInfo")["system"]["memLimitMB"] == 512, db.admin.command("hostInfo")["system"])
    c = json.loads(docker("inspect", name).stdout)[0]
    check("it does not run as root", c["Config"]["User"] == "65532:65532")
    check("it becomes healthy", until(lambda: state(name)["Health"]["Status"] == "healthy", 20), state(name)["Health"])
    docker("kill", "-s", "STOP", name)
    r = docker("exec", name, "/usr/bin/sandpiperdb-health", ok=False)
    check("a server that hangs is not healthy", r.returncode == 1, r)
    docker("kill", "-s", "CONT", name)
    docker("kill", name)
    docker("start", name)
    check("what was confirmed survives a kill", client(port(name)).shop.birds.count_documents({}) == 20000)
    t = time.time()
    docker("stop", "-t", "60", name)
    check("it stops by itself, and soon", state(name)["ExitCode"] == 0 and time.time() - t < 10, state(name))
    name, p = run("again", opts=root, volume="one")
    db = client(p)
    check("another container finds the data and the user", db.shop.birds.count_documents({}) == 20000)
    db.admin.command({"createBackup": 1, "backupDir": "/data/backup-a"})
    docker("rm", "-f", name)
    # as docs/docker.md says to turn a server into a replica set of one, which transactions need
    key = file("key", "c2FuZHBpcGVyc2FuZHBpcGVyc2FuZHBpcGVy\n")
    os.chmod(key, 0o600)
    os.chown(key, 65532, 65532)
    name, p = run("set", "--replSet", "rs0", "--keyFile", "/run/secrets/key", opts=[*root, "-v", f"{key}:/run/secrets/key:ro"], volume="one")
    db = client(p)
    db.admin.command({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": "localhost:27017"}]}})
    until(lambda: db.admin.command("hello")["isWritablePrimary"], 20)
    db = client(p) # one that has learnt what the server is now
    with db.start_session() as s, s.start_transaction():
        db.shop.birds.insert_one({"_id": -1}, session=s)
    check("a replica set of one has transactions", db.shop.birds.count_documents({}) == 20001)
    docker("rm", "-f", name)
    name = f"{tag}-back"
    names.add(name)
    docker("run", "-d", "--name", name, *HARD, "-p", "127.0.0.1::27017", "-v", f"{tag}-one:/data", "--entrypoint", "/usr/bin/sandpiperdb",
           image, "--dbpath", "/data/backup-a", "--bind_ip", "0.0.0.0", "--auth")
    check("a backup starts as a server of its own", client(port(name)).shop.birds.count_documents({}) == 20000)

def encrypted():
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
                    "-keyout", f"{work}/k", "-out", f"{work}/ca.pem"], check=True, capture_output=True)
    pem = file("server.pem", open(f"{work}/k").read() + open(f"{work}/ca.pem").read())
    name, p = run("tls", "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", "/run/secrets/pem", "--tlsCAFile", "/run/secrets/pem", "--tlsAllowConnectionsWithoutCertificates",
                  opts=["-e", "SANDPIPERDB_ROOT_USERNAME=admin", "-e", "SANDPIPERDB_ROOT_PASSWORD=s3cret", "-v", f"{pem}:/run/secrets/pem:ro"])
    check("TLS works", client(p, tls=True, tlsCAFile=f"{work}/ca.pem").admin.command("ping")["ok"] == 1)
    check("and is healthy too", until(lambda: state(name)["Health"]["Status"] == "healthy", 20), state(name)["Health"])

try:
    alone()
    encrypted()
finally:
    if bad: [print(f"--- {n}\n{docker('logs', n, ok=False).stderr[-3000:]}") for n in names]
    for n in names: docker("rm", "-f", n, ok=False)
    for v in volumes: docker("volume", "rm", v, ok=False)
print(f"{len(bad)} wrong")
sys.exit(bool(bad))
