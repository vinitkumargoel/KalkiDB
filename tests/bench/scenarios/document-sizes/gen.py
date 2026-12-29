"""Makes the documents of each case, the same bytes for both servers. usage: gen.py <folder> [case...]
Case names are <content>-<shape>-<size>. Every document starts with _id, created and ends with status and views, in the nested ones at the deepest level."""
import bson, datetime, glob, os, random, re, struct, subprocess, sys
SIZES = {"100B": 100, "1KB": 1000, "10KB": 10_000, "100KB": 100_000, "1MB": 1_000_000, "8MB": 8_000_000}
COUNT = {"100B": 1_000_000, "1KB": 256_000, "10KB": 25_600, "100KB": 2_560, "1MB": 256, "8MB": 32}
CASES = [f"{c}-{s}" for c in ("text-flat", "text-nested", "random-flat") for s in SIZES if (c, s) != ("text-nested", "100B")] + ["text-deep-10KB"]
DEPTH = {"nested": 10, "deep": 80}
NAMES = "Aarav Priya Rohan Ananya Vikram Meera Arjun Kavya Daniel Sofia Lucas Emma Noah Olivia Liam Mia Chen Wei Yuki Haruto Fatima Omar Amara Kwame Elena Ivan Lars Ingrid Mateo Camila".split()
def corpus():
    """Sentences from the English documentation that this machine has (Markdown, reStructuredText and Perl's manuals)."""
    fs = subprocess.run("find /usr /opt /root/.cargo /root/.rustup -xdev ( -name *.md -o -name *.rst -o -name *.pod ) -size +3k".split(), capture_output=True, text=True).stdout.splitlines()
    seen = {}
    for f in sorted(fs):
        for par in re.split(r"\n\s*\n", open(f, errors="ignore").read()):
            if par[:1] in " \t#|=-*`.<": continue
            for s in re.split(r"(?<=[.!?]) +", " ".join(par.split())):
                if 40 < len(s) < 400 and s.isascii() and sum(ch.isalpha() or ch == " " for ch in s) > .9 * len(s): seen[s] = 1
    return list(seen)
class Text:
    def __init__(self, r, s): self.r, self.s = r, s
    def __call__(self, n):
        o, k = [], 0
        while k < n: x = self.r.choice(self.s); o.append(x); k += len(x) + 1
        return " ".join(o)[:n]
def make(case, S, folder):
    content, shape, size = case.split("-"); want, n = SIZES[size], COUNT[size]; r = random.Random(case); text = Text(r, S)
    t0 = datetime.datetime(2026, 1, 1); oid = bson.ObjectId(b"\0" * 12)
    def when(): return t0 + datetime.timedelta(seconds=r.randrange(30_000_000))
    def flat():
        k = {"100B": 1, "1KB": 4, "10KB": 10}.get(size, 20); each = max(8, (want - 72 - 13 * k) // k)
        d = {"_id": oid, "created": when()}
        for i in range(k): d[f"part{i:02}"] = text(each) if content == "text" else r.randbytes(each)
        d["status"] = "live"; d["views"] = r.randrange(1000); return d
    pool = [] if shape == "flat" else [{"author": r.choice(NAMES), "at": when(), "likes": r.randrange(500), "text": text(r.randrange(30, 160))} for _ in range(30_000)]
    pl = [len(bson.encode(p)) + 4 for p in pool]
    def nested():
        D = DEPTH[shape]; left = (want - 60) / D; d = {"status": "live", "views": r.randrange(1000)}
        for i in range(D):
            lv = {"author": r.choice(NAMES), "likes": r.randrange(500)}; room = left - 52
            if room > 180:
                c = []
                while room > 90: j = r.randrange(len(pool)); c.append(pool[j]); room -= pl[j]
                lv["replies"] = c
            elif room > 14: lv["text"] = text(int(room - 12))
            lv["next"] = d; d = lv
        return {"_id": oid, "created": when(), **d}
    f = open(f"{folder}/{case}.tmp", "wb"); ls = []; f.write(struct.pack("<I", n) + bytes(4 * n))
    for _ in range(n): b = bson.encode(flat() if shape == "flat" else nested()); ls.append(len(b)); f.write(b)
    f.seek(4); f.write(struct.pack(f"<{n}I", *ls)); f.close(); os.rename(f"{folder}/{case}.tmp", f"{folder}/{case}")
    print(case, n, "documents, mean", sum(ls) // n, "min", min(ls), "max", max(ls), "MB", sum(ls) // 10**6, flush=True)
if __name__ == "__main__":
    S = corpus(); print(len(S), "sentences,", sum(map(len, S)), "characters", flush=True)
    for c in sys.argv[2:] or CASES: make(c, S, sys.argv[1])
