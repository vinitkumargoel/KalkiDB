"""A change stream that has much to read which is of no concern to it answers in time and keeps up, although collections come and go meanwhile,
and a token that it gives on the way is one to go on from."""
from lab import *

s, = replset(1)
c = s.c.shop
c.create_collection("quiet")
for i in range(20):
    c.create_collection(f"more{i}")
stream = c.quiet.watch(max_await_time_ms=500)
if stream.try_next() is not None:
    setup("there is an event already")
begun, over, given = stream.resume_token, threading.Event(), [0]


def often(*commands, rest=0.):
    w, all_ = Wire(s.port, 60), [msg(1, "shop", c) for c in commands]
    while not over.is_set():
        for m in all_:
            w.s.sendall(m)
            w.recv()
        time.sleep(rest)


def events():
    while not over.is_set():
        c.quiet.insert_one({"_id": given[0]})
        given[0] += 1
        time.sleep(.02)


work = [threading.Thread(target=events)]
for n in range(2):
    b = f"busy{n}"
    work.append(threading.Thread(target=often, args=({"insert": b, "documents": [{"a": 1}] * 1000}, {"update": b, "updates": [{"q": {}, "u": {"$inc": {"a": 1}}, "multi": True}]},
                                                     {"delete": b, "deletes": [{"q": {}, "limit": 0}]})))
for n in range(6):
    t = f"come{n}"
    work.append(threading.Thread(target=often, args=({"insert": t, "documents": [{"a": 1}]}, {"createIndexes": t, "indexes": [{"key": {"a": 1}, "name": "a"}]}, {"drop": t}), kwargs={"rest": .002}))
[t.start() for t in work]
seen, tokens, longest, end = [], [], 0, time.monotonic() + 10
while time.monotonic() < end:
    t = time.monotonic()
    e = stream.try_next()
    longest = max(longest, time.monotonic() - t)
    tokens.append((len(seen), stream.resume_token))
    if e:
        seen.append(e["documentKey"]["_id"])
behind = given[0] - len(seen)
over.set()
[t.join() for t in work]
last = time.monotonic() + 30
while len(seen) < given[0] and time.monotonic() < last:
    e = stream.try_next()
    if e:
        seen.append(e["documentKey"]["_id"])
print(f"{given[0]} events, {behind} behind at the end; the longest answer took {longest:.2f} s")
bad = []
if seen != list(range(given[0])):
    bad.append(f"{len(seen)} of {given[0]} events came")
if longest > 2:
    bad.append(f"an answer took {longest:.1f} s in place of half a second")
if behind > 50:
    bad.append(f"it was {behind} events behind")
for n, token in tokens[-40::8]:
    with c.quiet.watch(resume_after=token, max_await_time_ms=1000) as again:
        e, until_ = None, time.monotonic() + 20
        while e is None and time.monotonic() < until_ and n < given[0]:
            e = again.try_next()
        if n < given[0] and (e is None or e["documentKey"]["_id"] not in (n, n + 1)):
            bad.append(f"after resuming behind event {n} the next one was {e and e['documentKey']}")
verdict(bool(bad), "; ".join(bad) if bad else "it keeps up")
