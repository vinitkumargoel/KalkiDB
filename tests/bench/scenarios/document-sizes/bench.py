"""One round: each case with a new, empty server, KalkiDB and MongoDB one after the other. One JSON line per case and server.
usage: bench.py <results.jsonl> <round> [case...]     Even rounds start with MongoDB. Needs Docker, root, ./client, gen.py's files in ../data and ../kalkidb
Both servers run in the image mongo:9.0.9 with the same limits: CPUs 0-1 and 4 GB of memory. The clients have CPUs 2-3. Both have their default settings."""
import bson, json, os, struct, subprocess as sp, sys, threading, time
import pymongo
import gen
P, BOX, IMAGE, HERE = 27100, "docsize", "mongo:9.0.9", os.path.dirname(os.path.abspath(__file__))
DATA, DB = f"{HERE}/../data", f"{HERE}/../db"
def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
def message(cmd):
    """The bytes of a command and where the _id in it is, which the client replaces."""
    b = bson.encode(cmd); m = struct.pack("<iiiiIB", len(b) + 21, 1, 0, 2013, 0, 0) + b; return m, m.index(b"\xee" * 12)
def templates(case):
    path = "next." * gen.DEPTH.get(case.split("-")[1], 0); i = {"_id": bson.ObjectId(b"\xee" * 12)}; w = {"w": 1, "j": False}
    return {"read": {"find": "docs", "filter": i, "limit": 1, "singleBatch": True, "$db": "bench"},
            "field": {"find": "docs", "filter": i, "projection": {path + "status": 1, "_id": 0}, "limit": 1, "singleBatch": True, "$db": "bench"},
            "update": {"update": "docs", "updates": [{"q": i, "u": {"$inc": {path + "views": 1}}}], "writeConcern": w, "$db": "bench"}}
class Server:
    def __init__(self, name):
        self.name = name; sh("docker", "rm", "-f", BOX, ok=False); sh("rm", "-rf", DB); os.makedirs(DB)
        exe = "mongod" if name == "mongodb" else "/kalkidb"
        self.id = sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0,1", "--memory", "4g", "--memory-swap", "4g", "--user", "root", "-v", f"{DB}:/data/db", "-v", f"{HERE}/../kalkidb:/kalkidb:ro",
                     "--entrypoint", exe, IMAGE, "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
        self.c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=30000); self.c.admin.command("ping")
        self.pid = sh("docker", "inspect", "-f", "{{.State.Pid}}", BOX); self.peak = 0; self.live = True
        threading.Thread(target=self.watch, daemon=True).start()
    def own(self): return next(int(l.split()[1]) for l in open(f"/proc/{self.pid}/status") if l.startswith("RssAnon")) / 1000
    def watch(self):
        while self.live:
            try: self.peak = max(self.peak, self.own())
            except Exception: return
            time.sleep(.05)
    def written(self): return next(int(l.split()[1]) for l in open(f"/proc/{self.pid}/io") if l.startswith("write_bytes")) / 1e6
    def cpu(self): f = open(f"/proc/{self.pid}/stat").read().rsplit(")", 1)[1].split(); return (int(f[11]) + int(f[12])) / 100
    def flush(self): self.c.admin.command("fsync"); os.sync()
    def disk(self):
        """MB taken on the disk: all, and without the journal, which MongoDB makes 100 MB large at the start."""
        t = j = 0
        for r, _, fs in os.walk(DB):
            for f in fs:
                try: s = os.stat(os.path.join(r, f)).st_blocks * 512 / 1e6
                except FileNotFoundError: continue
                t += s; j += s * ("journal" in r)
        return {"all": round(t, 1), "without_journal": round(t - j, 1)}
    def memory(self): return {"own": round(self.own(), 1), "peak": round(self.peak, 1)}
    def stop(self): self.live = False; self.c.close(); sh("docker", "stop", "-t", "60", BOX); sh("docker", "rm", "-f", BOX); sh("rm", "-rf", DB)
def one(name, case, rnd, scale=1):
    size = gen.SIZES[case.split("-")[2]]; big = size >= 100_000; s = Server(name); new = 1 << 22; res = {}; t0 = time.time()
    def go(work, kind, conns, secs, batch=1):
        nonlocal new
        tpl, off = message(templates(case).get(kind, {"x": bson.ObjectId(b"\xee" * 12)})); open("/tmp/tpl", "wb").write(tpl); w0, c0 = s.written(), s.cpu(); s.peak = 0
        r = sp.run(["taskset", "-c", "2,3", HERE + "/client", str(P), kind, str(conns), str(min(2, conns)), str(secs * scale), "0", f"{DATA}/{case}", "/tmp/tpl", str(batch), str(off), str(new)], capture_output=True, text=True)
        assert r.returncode == 0 and not r.stderr, (name, case, work, r.stderr[:500]); x = json.loads(r.stdout); x["server_cpu_s"] = round(s.cpu() - c0, 2); new += 1 << 20
        if kind in ("load", "insert", "update"): s.flush(); x["written_mb"] = round(s.written() - w0, 1)
        x["peak_own_mb"] = round(s.peak, 1); res[work] = x
    try:
        res["idle"] = {**s.memory(), "disk": s.disk()}
        go("load", "load", 4, 0, max(1, min(500, 4_000_000 // size))); time.sleep(1); res["loaded"] = {**s.memory(), "disk": s.disk()}
        d = s.c.bench.docs; assert d.count_documents({}) == gen.COUNT[case.split("-")[2]]
        # the documents come back as they went in, and one field is the one asked for
        f = open(f"{DATA}/{case}", "rb"); n = struct.unpack("<I", f.read(4))[0]; ls = struct.unpack(f"<{n}I", f.read(4 * n))
        for i, raw in zip((0, 1), (f.read(ls[0]), f.read(ls[1]))):
            o = bson.ObjectId(struct.pack(">I", 0x65000000 + i // 1000) + b"\x7a\x11\xc3\x5e\x09" + struct.pack(">I", i << 8)[:3])
            assert s.c.bench.get_collection("docs", codec_options=bson.CodecOptions(document_class=bson.raw_bson.RawBSONDocument)).find_one({"_id": o}).raw == raw[:9] + o.binary + raw[21:]
        go("read-16", "read", 16, 2); go("read-1", "read", 1, 1.5); go("field-16", "field", 16, 2); go("field-1", "field", 1, 1.5); res["read"] = s.memory()
        go("update-16", "update", 16, 5 if big else 2); go("update-1", "update", 1, 1.5)
        time.sleep(3); s.flush(); res["updated"] = {**s.memory(), "disk": s.disk()}
        go("insert-16", "insert", 16, 5 if big else 2); go("insert-1", "insert", 1, 1.5); res["end"] = {**s.memory(), "disk": s.disk()}
        res["version"] = s.c.server_info()["version"]
    finally: s.stop()
    line = {"round": rnd, "server": name, "case": case, "took": round(time.time() - t0, 1), "load1": os.getloadavg()[0], **res}
    open(sys.argv[1], "a").write(json.dumps(line) + "\n")
    print(rnd, name, case, line["took"], "s", {k: v["ops_s"] for k, v in res.items() if "ops_s" in v}, res["loaded"], res["updated"], flush=True)
if __name__ == "__main__":
    rnd = int(sys.argv[2])
    for case in sys.argv[3:] or gen.CASES:
        for name in ("kalkidb", "mongodb")[::1 if rnd % 2 else -1]: one(name, case, rnd, float(os.environ.get("SCALE", 1)))
