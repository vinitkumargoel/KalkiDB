#!/usr/bin/env python3
"""A newsroom at work, the same steps on both servers; every answer and then every document is compared.

    python3 lockstep.py [seed] [steps]"""
import random, sys
from cms import *
from lib import *
from values import value, NAMES

LOCALES = {"en": None, "de": "en", "de-AT": "de", "ja": "en", "pt": "es", "es": "en", "pt-BR": "pt"}
def main(seed, steps):
    rng = random.Random(seed); p = Pair(f"cms{seed}"); s = Site(p, rng); s.install(LOCALES); W = "river stone Über naïve 日本 running runs the news of market café red blue".split()
    words = lambda n=4: " ".join(rng.choice(W) for _ in range(rng.randint(1, n)))
    def fitting(kind):
        return {"text": words, "rich": lambda: {"blocks": [{"kind": rng.choice(["p", "img", "quote"]), "n": rng.randint(0, 6), "text": words()} for _ in range(rng.randint(0, 4))]}, "number": lambda: rng.choice([rng.randint(-5, 50), rng.random() * 10, Int64(7), Decimal128("7.0")]), "money": lambda: Decimal128(f"{rng.randint(0, 999)}.{rng.randint(0, 99):02}"),
            "date": lambda: s.now - dt.timedelta(hours=rng.randint(-99, 999)), "flag": lambda: rng.random() < .5, "ref": lambda: rng.choice(ids) if ids else None, "list": lambda: [rng.choice([words(1), rng.randint(0, 9)]) for _ in range(rng.randint(0, 5))], "any": lambda: value(rng)}[kind]()
    ids, keys = [], [n for n in NAMES if n != "."]        # MongoDB takes the rule for "." to be about ""
    def new_field():
        k = rng.choice(list(KINDS)); f = {"key": rng.choice(keys), "kind": k, "title": words(2)}
        if rng.random() < .3 and k == "text": f["rule"] = {"maxLength": rng.randint(5, 30), "pattern": rng.choice(["^[a-zA-ZÜ日]", "e", " "])}
        if rng.random() < .3 and k == "number": f["rule"] = {"minimum": rng.randint(-5, 5), "multipleOf": rng.choice([1, 0.5, 2])}
        if rng.random() < .3 and k == "list": f["rule"] = {"maxItems": rng.randint(1, 5), "uniqueItems": rng.random() < .5, "items": {"bsonType": ["string", "int"], "description": "a tag"}}
        if rng.random() < .2: f["need"] = True
        return f
    def define():
        fs = {f["key"]: f for f in [{"key": "title", "kind": "text"}, {"key": "body", "kind": "rich"}] + [new_field() for _ in range(rng.randint(2, 6))]}
        s.define(f"t{len(s.types)}", list(fs.values()), closed=rng.random() < .3)
    for _ in range(3): define()
    def some_type(): return rng.choice(sorted(s.types))
    def key_of(t): return rng.choice(s.types[t]["fields"])["key"]
    def node(t, deep=0):
        if deep < 2 and rng.random() < .4: return {"join": rng.choice(["all", "any", "none"]), "rows": [node(t, deep + 1) for _ in range(rng.randint(1, 3))]}
        k = rng.choice(s.types[t]["fields"]); g = lambda: fitting(k["kind"]) if rng.random() < .7 else value(rng)
        return {"key": k["key"], "op": rng.choice(["is", "not", "over", "under", "set", "empty", "in", "like", "between"]), "value": [g(), g()] if rng.random() < .1 else g(), "to": g()}
    def create():
        t = some_type(); f = {}
        for x in s.types[t]["fields"]:
            if rng.random() < .85: f[x["key"]] = fitting(x["kind"]) if rng.random() < .93 else value(rng)
        refs = [{"field": key_of(t), "to": rng.choice(ids)} for _ in range(rng.randint(0, 3))] if ids else []
        i = s.create(t, f, f"u{rng.randint(1, 9)}", rng.randint(1, 3), [rng.choice(W) for _ in range(rng.randint(0, 3))], rng.choice(ids) if ids and rng.random() < .4 else None, rng.choice([None, words(2).replace(" ", "-"), f"s{len(ids)}"]), refs, {rng.choice(["a", "b", "ü"]): value(rng)} if rng.random() < .4 else None)
        if i: ids.append(i); owner[i] = t
    owner = {}
    def one(): return rng.choice(ids)
    def edit():
        i = one(); k = next(f for f in s.types[owner[i]]["fields"] if rng.random() < .3 or f is s.types[owner[i]]["fields"][-1]); s.edit(i, k["key"], fitting(k["kind"]) if rng.random() < .85 else value(rng), rng.choice([None, None, 1, 2]))
    def page(): s.page(one(), rng.choice(s.locales), rng.randint(0, 3))
    def lists(): t = some_type(); s.listing(t, node(t), rng.choice(["updated", "pos", "slug", f"f.{key_of(t)}" if (k := key_of(t)) and not odd(k) else "v"]) if False else rng.choice(["updated", "pos", "slug", "f.title", "f.body", "v"]), rng.randint(0, 2), rng.randint(1, 12), rng.choice(["entries", "entries", "published"]))
    def field_change():
        t = some_type(); w = rng.random(); k = key_of(t)
        if w < .4:
            f = new_field()
            if all(x["key"] != f["key"] for x in s.types[t]["fields"]): s.add_field(t, f, fitting(f["kind"]))
        elif k not in ("title", "body"): s.rename_field(t, k, rng.choice(keys)) if w < .7 else s.convert_field(t, k, rng.choice(list(KINDS)))
    acts = [(create, 22), (edit, 20), (lambda: s.translate(one(), rng.choice(s.locales), rng.choice(["title", "", "a.b", "名前", "$x"]), rng.choice([words(), "", None, 3])), 10), (page, 8), (lists, 22), (field_change, 1.5), (define, .15),
        (lambda: s.blocks(one(), rng.choice(["add", "mark", "drop", "sort", "swap", "inc"]), rng.randint(0, 3), rng.choice([True, None, "img", {"kind": "img", "n": rng.randint(0, 9)}])), 6), (lambda: s.publish(one(), rng.choice(s.locales)), 7), (lambda: s.schedule(one(), s.now + dt.timedelta(minutes=rng.randint(1, 90)), rng.choice(["publish", "publish", "unpublish"])), 5),
        (lambda: s.tick(rng.randint(1, 30)), 5), (lambda: s.revert(one(), rng.randint(1, 4)), 3), (lambda: s.diff(one(), 1, rng.randint(2, 5)), 3), (lambda: s.move(one(), one()), 3), (lambda: s.delete(one()), 1), (lambda: s.facets(t := some_type(), key_of(t), node(t)), 5),
        (lambda: s.feed(some_type(), rng.choice(s.locales)), 2), (lambda: s.search(words(3)), 3), (lambda: s.tree(one()), 2), (lambda: s.missing(rng.choice(s.locales)), 1), (s.dashboard, 1), (lambda: s.page_by_url(some_type(), "/T1/" + words(2).upper().replace(" ", "-")), 2)]
    for _ in range(8): create()
    for n in range(steps):
        rng.choices([a for a, _ in acts], [w for _, w in acts])[0]()
        if n % 500 == 499:
            print(n + 1, len(ids), p.n, sum(p.kinds.values()), flush=True)
            for c in ["entries", "published", "revisions", "jobs", "types"]: s.find(c, {}, f"all of {c}", sort={"_id": 1})
    for t in sorted(s.types): s.invalid(t)
    return p.summary()
if __name__ == "__main__": sys.exit(main(int((sys.argv[1:2] or [1])[0]), int((sys.argv[2:3] or [2000])[0])))
