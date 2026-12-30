"""Prints where the answers in a file of differences part. python3 show.py [file] [text in the name]"""
import json, sys
from bson import json_util
def walk(a, b, p=""):
    if type(a) is type(b) and isinstance(a, dict):
        if list(a) != list(b): yield p, "fields " + str(list(a)), str(list(b))
        for k in a:
            if k in b: yield from walk(a[k], b[k], f"{p}.{k}")
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b): yield p, f"{len(a)} items", f"{len(b)} items"
        for i, (x, y) in enumerate(zip(a, b)): yield from walk(x, y, f"{p}.{i}")
    elif type(a) is not type(b) or a != b: yield p, repr(a), repr(b)
for l in open(sys.argv[1] if len(sys.argv) > 1 else "/tmp/airline-differences.jsonl"):
    d = json_util.loads(l)
    if len(sys.argv) > 2 and sys.argv[2] not in d["what"]: continue
    print("==", d["what"], "|", d["kind"], "\n  ", json_util.dumps(d["command"])[:int(sys.argv[3]) if len(sys.argv) > 3 else 700])
    for i, x in enumerate(walk(d["mongodb"], d["kalkidb"])):
        if i < 6: print("    at", x[0], "\n      MongoDB", x[1][:300], "\n      KalkiDB", x[2][:300])
