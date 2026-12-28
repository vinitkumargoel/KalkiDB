"""A document that changes language at every string is indexed about as fast as one in a single language."""
from lab import *

took = {}
s = Server()
db = s.c.t
words = " ".join(f"w{i:x}" for i in range(250000))
for name, langs in (("one language", ("french", "french")), ("alternating", ("french", "english"))):
    db.a.drop()
    db.a.create_index([("$**", "text")], default_language="french")
    d = {"_id": 1, "a": words, "b": [{"language": langs[i % 2], "a": "x"} for i in range(20000)]}
    t = time.time()
    try:
        db.a.insert_one(d)
    except pymongo.errors.WriteError as e:
        if "File too large" not in str(e):
            raise
        skip("this build's log segments are too small for the document")
    took[name] = round(time.time() - t, 2)
    print(name, took[name], "s", flush=True)
verdict(took["alternating"] > took["one language"] * 1.5 + 1, "changing language makes the index much slower")
