"""filemd5 panics on a chunk whose data is BinData of subtype 2 and shorter than 4 bytes. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
import base64, os, shutil, socket, subprocess, sys, tempfile, time
import pymongo
from bson import Binary, SON

def port():
    for p in range(31300, 31400):
        with socket.socket() as s:
            try: s.bind(("127.0.0.1", p)); return p
            except OSError: pass
    sys.exit("no free port")

def main(c):
    import bson
    d = c.t
    d.fs.chunks.create_index([("files_id", 1), ("n", 1)])
    # pymongo adds an inner length to subtype 2, so make the bytes by hand: as subtype 0, then change the subtype
    doc = bson.encode({"_id": 1, "files_id": 1, "n": 0, "data": Binary(b"", 5)})
    at = doc.index(b"\x05data\0") + 6 + 4
    doc = doc[:at] + b"\x02" + doc[at + 1:]
    from bson.raw_bson import RawBSONDocument
    print(d.command("insert", "fs.chunks", documents=[RawBSONDocument(doc)]))
    try: r = d.command("filemd5", 1)
    except pymongo.errors.OperationFailure as e: r = e.details
    print(r)
    return "internal error" if "internal" in str(r.get("errmsg", "")).lower() or r.get("code") == 1 else ""

d, p = tempfile.mkdtemp(prefix="c4-"), port()
srv = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(p), "--dashboard", "off", *[]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    bad = main(c)
finally:
    srv.kill(); srv.wait(); shutil.rmtree(d, ignore_errors=True)
print("BUG:" if bad else "fixed", bad or "")
sys.exit(1 if bad else 0)
