"""usage: compare.py <folders with reports of one database, joined by commas> <the same of the other>   Lists the tests of suite.sh whose results differ. Later folders win."""
import collections, glob, sys, xml.etree.ElementTree as E


def results(folders):
    r = {}
    for d in folders.split(","):
        for f in sorted(glob.glob(d + "/TEST-*.xml")):
            seen = collections.Counter()
            for t in E.parse(f).getroot().iter("testcase"):
                k = (t.get("classname"), t.get("name"))
                seen[k] += 1
                r[(*k, seen[k])] = "failed" if t.find("failure") is not None or t.find("error") is not None else "skipped" if t.find("skipped") is not None else "passed"
    return r


a, b = map(results, sys.argv[1:3])
print("first:", dict(collections.Counter(a.values())), " second:", dict(collections.Counter(b.values())))
for k in sorted(set(a) | set(b)):
    if a.get(k) != b.get(k):
        print("differs:", *k, a.get(k), b.get(k))
print("fail on both:", [f"{k[0]}.{k[1]}" for k in sorted(a) if a[k] == "failed" == b.get(k)])
