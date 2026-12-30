"""A schema's "encrypt" took values that no client had encrypted: too short ones, and a client's own notes, which hold the value as it is."""
from lab import *
db = Server().c.t
key = b"k" * 16
made = lambda kind, t=2: Binary(bytes([kind]) + key + bytes([t]) + b"i" * 16 + b"c" * 16 + b"m" * 32, 6)
bad = {"empty": Binary(b"", 6), "only a kind": Binary(b"\1", 6), "no cipher text": Binary(b"\1" + key + b"\2", 6), "half a block": Binary(bytes(made(1)) + b"x", 6),
       "a note with the value in it": Binary(b"\0" + bson.encode({"v": "secret" * 20}), 6), "a note for queries": Binary(b"\3" + bson.encode({"v": "secret" * 20}), 6), "text": "secret"}
took = []
for coll, rule in {"any": {}, "strings": {"bsonType": "string", "algorithm": "AEAD_AES_256_CBC_HMAC_SHA_512-Random", "keyId": [Binary(key, 4)]}}.items():
    db.create_collection(coll, validator={"$jsonSchema": {"properties": {"a": {"encrypt": rule}}}})
    took += [f"{coll}: {k}" for k, v in bad.items() if not isinstance(attempt(db[coll].insert_one, {"a": v}), str)]
    for kind in (1, 2):
        db[coll].insert_one({"a": made(kind)})
if not isinstance(attempt(db.strings.insert_one, {"a": made(1, 16)}), str):
    took.append("strings: a number")
db.any.insert_one({"a": Binary(b"\x0e" + key + b"\2" + b"c" * 100, 6)})   # of a field that can be queried
verdict(took, f"taken as encrypted: {took}")
