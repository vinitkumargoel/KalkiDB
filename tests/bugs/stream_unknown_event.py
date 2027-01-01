"""A resume token of an event that never was is refused, and those of real events are good."""
from lab import *
s, = replset(1)
c, bad = s.c, []
with c.t.a.watch(max_await_time_ms=500) as st:
    st.try_next()
    with c.start_session() as x, x.start_transaction():
        c.t.a.insert_many([{"_id": i} for i in range(5)], session=x)
    c.t.a.insert_one({"_id": 5})
    tokens = [next(st)["_id"] for _ in range(6)]
for i, t in enumerate(tokens[:5]):
    with c.t.a.watch(resume_after=t, max_await_time_ms=500) as st:
        e = st.try_next()
        if not e or e["documentKey"]["_id"] != i + 1:
            bad.append(f"behind event {i} comes {e}")
real = tokens[1]["_data"]
at = real.index("6E04")
for what, n in (("a few too many", "00000009"), ("a large number", "000003E7")):
    for num in (n,):
        made = {"_data": real[:at - 8] + num + real[at:]}
        def go():
            with c.t.a.watch(resume_after=made, max_await_time_ms=500) as st:
                return [st.try_next() for _ in range(3)]
        r = attempt(go)
        print(what, str(r)[:160])
        if "280" not in str(r)[:40]:
            bad.append(f"{what} was accepted")
verdict(bad, "; ".join(bad) or "refused")
