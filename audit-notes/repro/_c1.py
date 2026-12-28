"""Shared by the scripts of challenger c1: starts a small server of its own and stops it again."""
import atexit, os, shutil, signal, socket, struct, subprocess, sys, tempfile, time
import bson, pymongo

BASE = "/tmp/c1"


def server(port, *more, dashboard="off"):
    os.makedirs(BASE, exist_ok=True)
    d = tempfile.mkdtemp(dir=BASE)
    log = open(d + ".log", "wb")
    p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(port), "--dashboard", dashboard, *more], stdout=log, stderr=log)

    def stop():
        if p.poll() is None:
            p.send_signal(signal.SIGKILL)
            p.wait()
        shutil.rmtree(d, ignore_errors=True)
    atexit.register(stop)
    for _ in range(150):
        try:
            socket.create_connection(("127.0.0.1", port), 1).close()
            break
        except OSError:
            time.sleep(0.1)
    p.log = d + ".log"
    return p


def script(c, body, args=()):
    """What a $function gives, or the error."""
    try:
        pipe = [{"$documents": [{"_id": 1}]}, {"$project": {"r": {"$function": {"body": body, "args": list(args), "lang": "js"}}}}]
        return list(c.t.aggregate(pipe))[0].get("r")
    except pymongo.errors.PyMongoError as e:
        return "ERROR " + str(e)[:160]


def expect(port, cases):
    """cases: (what, function, wanted). Ends with 1 if any differs."""
    server(port)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    bad = 0
    for what, body, want in cases:
        got = script(c, body)
        ok = want(got) if callable(want) else got == want
        bad |= not ok
        print("ok " if ok else "BUG", what, "->", got)
    sys.exit(bad)


def msg(n, db, cmd):
    b = b"\0" * 5 + bson.encode({**cmd, "$db": db})
    return struct.pack("<iiii", 16 + len(b), n, 0, 2013) + b
