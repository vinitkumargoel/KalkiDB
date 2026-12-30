"""run.py [seed] [steps]: the application on both servers in step. Every answer, then all that is stored, is compared to the byte."""
import sys
import bson
from both import *
from food import Trace
def subst(x, db): return {k: subst(v, db) for k, v in x.items()} if isinstance(x, dict) else [subst(v, db) for v in x] if isinstance(x, list) else x.replace("$DB.", db + ".") if isinstance(x, str) else x
def main(seed, steps):
    db = f"trace{seed}"; b = Both(db, f"/tmp/ft-diffs-{seed}.jsonl"); b.each(lambda d: d.client.drop_database(db))
    def do(name, cmd, db=None):
        if "bulkWrite" in cmd: cmd = {**cmd, "nsInfo": subst(cmd["nsInfo"], b.db)}
        x = b(name, cmd, db=db, words=True)
        return [plain(d) for d in x["docs"]] if "docs" in x else plain(x["reply"]) if "reply" in x else x
    t = Trace(do, seed); t.setup()
    for i in range(steps): t.step()
    for name, cmd, _ in t.reports(): do(name, cmd)
    b.stored()
    for who, side in (("MongoDB", b.a), ("KalkiDB", b.b)):
        for s in t.sites:
            bad = t.check_chain(side.c[db].get_collection("ledger", RAW).find({"site": s["_id"]}).sort("seq", 1))
            if bad: print("BROKEN CHAIN", who, plain(bad.raw))
    print(f"seed {seed}: {len(t.lots)} lots, {sum(n for n, _ in t.head.values())} events in chains"); return b.report()
if __name__ == "__main__": sys.exit(1 if main(int(sys.argv[1]) if len(sys.argv) > 1 else 1, int(sys.argv[2]) if len(sys.argv) > 2 else 1500) else 0)
