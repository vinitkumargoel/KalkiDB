"""One user with many change streams doesn't take all the files that a router may open from the others."""
import resource
from guarded import *
from door_lab import check, done

with Guarded(2) as k:
    k.r.app.c.insert_one({"_id": 1})
    r = k.servers["router0"]
    r.stop()
    r.limits = {resource.RLIMIT_NOFILE: 512}
    r._c = None
    r.start() or setup(r.log()[-500:])
    root = sign(r)
    root.admin.command("createUser", "low", pwd="pw", roles=[{"role": "read", "db": "app"}])
    low, held, said = wire(r, "low"), [], None
    for i in range(400):
        d = low.run({"aggregate": "c", "pipeline": [{"$changeStream": {}}], "cursor": {}}, "app")
        if d["ok"] != 1:
            said = said or d
        else:
            held.append(d["cursor"]["id"])
    n = len(os.listdir(f"/proc/{r.p.pid}/fd"))
    check(n < 400, f"{len(held)} streams of one user hold {n} files of 512")
    check(said is None or said.get("code") == 264, f"what is too much is refused, and says so: {str(said)[:160]}")
    bad = [s for s in (attempt(lambda: sign(r).app.c.find_one()) for _ in range(20)) if isinstance(s, str)]
    check(not bad, f"others go on: {bad[:1]}")
    d = wire(r).run({"aggregate": "c", "pipeline": [{"$changeStream": {}}], "cursor": {}}, "app")
    check(d["ok"] == 1, f"also with a stream: {str(d)[:120]}")
done()
