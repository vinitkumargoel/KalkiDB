import pickle, sys, glob, os, math, json
def diff(a, b, path=""):
    """yields (kind, path, a, b): 'exact' differences and among them those within 1e-9"""
    if type(a) != type(b): yield ("type", path, a, b)
    elif isinstance(a, dict):
        if list(a) != list(b): yield ("fields", path, list(a), list(b))
        else:
            for k in a: yield from diff(a[k], b[k], path + "." + k)
    elif isinstance(a, list):
        if len(a) != len(b): yield ("length", path, len(a), len(b))
        else:
            for i, (x, y) in enumerate(zip(a, b)): yield from diff(x, y, path + f"[{i}]")
    elif a != b: yield ("rounding" if isinstance(a, float) and math.isclose(a, b, rel_tol=1e-9) else "value", path, a, b)
res = {}
for m in sorted(glob.glob("/home/user/b/answers/*-mongodb-*.pkl")):
    k = m.replace("mongodb", "kalkidb")
    if not os.path.exists(k): continue
    A, B = pickle.load(open(m, "rb")), pickle.load(open(k, "rb")); name = os.path.basename(m)[:-4].replace("-mongodb", ""); res[name] = {}
    for q in A:
        d = list(diff(A[q], B[q])); res[name][q] = {"rows": len(A[q]), "exact": not d, "rounding": sum(x[0] == "rounding" for x in d), "other": sum(x[0] != "rounding" for x in d)}
        if d: print(name, q, len(A[q]), "rows;", len(d), "differences, e.g.", d[:2])
    print(name, sum(r["exact"] for r in res[name].values()), "of", len(A), "identical")
json.dump(res, open("/home/user/b/answers.json", "w"), indent=1)
