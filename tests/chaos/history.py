"""Proves that a history of transactions could have happened under snapshot isolation, or names what is wrong with it.

Every value is appended once, to a list under some key, so the final lists tell in which order all writes happened and
a read tells exactly which writes it saw. From that follows who must have come before whom:
    ww  A's value is directly before B's in a list
    wr  B read a list that ends with A's value
    rw  A read a list to which B's value was added next, so A did not see B
    rt  A was answered before B began (or came earlier in the same session)
Snapshot isolation allows a cycle only if it has two rw steps in a row (write skew). Any other cycle is a proof of an
anomaly: lost updates, half a transaction seen, two readers that disagree about the order of writes, stale snapshots."""
from collections import defaultdict


class Txn:
    __slots__ = ("session", "began", "ended", "ok", "ops", "fresh", "what")

    def __init__(self, session, began, ended, ok, ops, fresh=True, what="txn"):
        """ok: True committed, False surely not, None unknown. ops: ("a", key, value) or ("r", key, list).
        fresh: it must see everything that was answered before it began."""
        self.session, self.began, self.ended, self.ok, self.ops, self.fresh, self.what = session, began, ended, ok, ops, fresh, what

    def __repr__(self):
        ops = " ".join(f"{k}+{v}" if o == "a" else f"{k}={list(v)[-3:]}({len(v)})" for o, k, v in self.ops)
        return f"{self.what}@{self.session}[{self.began:.3f}..{self.ended:.3f} {({True: 'ok', False: 'aborted', None: 'unknown'})[self.ok]}: {ops}]"


def check(history, final, most=8):
    """final: {key: list} as read after everything. Returns problems as text, the first few of each kind."""
    bad, count = [], defaultdict(int)

    def problem(kind, text):
        count[kind] += 1
        if count[kind] <= 3:
            bad.append(f"{kind}: {text}")

    writer, place = {}, {}
    for t in history:
        for o, k, v in t.ops:
            if o == "a":
                writer[v] = t
    for k, l in final.items():
        for i, v in enumerate(l):
            if (k, v) in place:
                problem("applied twice", f"value {v} is in {k} more than once, by {writer.get(v)}")
            place[k, v] = i
            if v not in writer:
                problem("invented", f"value {v} in {k} was never written")
            elif writer[v].ok is False:
                problem("aborted write kept", f"{v} in {k} by {writer[v]}")

    seen = set()
    for t in history:
        mine = [(k, v) in place for o, k, v in t.ops if o == "a"]
        if t.ok and not all(mine):
            problem("lost", f"confirmed but not there at the end: {[(k, v) for o, k, v in t.ops if o == 'a' and (k, v) not in place]} by {t}")
        elif t.ok is None and any(mine):
            if not all(mine):
                problem("half applied", repr(t))
            seen.add(t)
        elif t.ok:
            seen.add(t)

    # what each transaction saw of the others: {key: how many values}
    last_of = {}  # (txn, key) -> the last value it wrote there
    for t in history:
        for o, k, v in t.ops:
            if o == "a":
                last_of[t, k] = v
    saw = {}
    for t in history:
        own, view = defaultdict(list), {}
        for o, k, v in t.ops:
            if o == "a":
                own[k].append(v)
                continue
            l, n = list(v), len(own[k])
            if n and l[-n:] != own[k]:
                problem("own write not seen", f"{k} in {t}")
                continue
            l = l[: len(l) - n]
            if l != final.get(k, [])[: len(l)]:
                at = next((i for i, (a, b) in enumerate(zip(l, final.get(k, []))) if a != b), min(len(l), len(final.get(k, []))))
                w = writer.get(l[at]) if at < len(l) else None
                if t.ok is not True and w is not None and w.ok is not True:
                    view.clear()  # neither was confirmed: both may belong to a branch that a failover or power cut undid
                    break
                writes = [(a, b) in place for o_, a, b in t.ops if o_ == "a"]
                if t.ok is not True and not any(writes) and w is not None and w.ended >= t.began:
                    view.clear()  # this one didn't last, and saw the first try of a write that the client's driver sent again to the next primary
                    break
                problem("read what never was", f"{k} from position {at}: read {l[at:at + 4]}, in the end {final.get(k, [])[at:at + 4]}; written by {w}; read by {t}")
                continue
            if t.ok is not True and not any((a, b) in place for o_, a, b in t.ops if o_ == "a") and any(writer[v].ended >= t.ended for v in l if v in writer):
                view.clear()  # the same, only that the second try got the same place in the list: when it came there is not known from this
                break
            if view.setdefault(k, len(l)) != len(l):
                problem("read changed inside a transaction", f"{k}: {view[k]} then {len(l)} values, {t}")
            if l and l[-1] in writer and last_of[writer[l[-1]], k] != l[-1]:
                problem("half a transaction seen", f"{k} ends with {l[-1]}, but {writer[l[-1]]} wrote more; {t}")
        saw[t] = view

    nodes = [t for t in history if t in seen or saw[t]]
    number = {t: i for i, t in enumerate(nodes)}
    free, anti = defaultdict(dict), defaultdict(dict)  # node -> {node: why}
    for k, l in final.items():
        for a, b in zip(l, l[1:]):
            a, b = number.get(writer.get(a)), number.get(writer.get(b))
            if a is not None and b is not None and a != b:
                free[a].setdefault(b, f"ww {k}")
    for t in nodes:
        i = number[t]
        for k, n in saw[t].items():
            l = final.get(k, [])
            if n:
                w = number.get(writer.get(l[n - 1]))
                if w is not None and w != i:
                    free[w].setdefault(i, f"wr {k}")
            if n < len(l):
                w = number.get(writer.get(l[n]))
                if w is not None and w != i:
                    anti[i].setdefault(w, f"rw {k}")

    # Time as a chain: each answered transaction leads to the next moment, each moment to the transactions that began after it.
    size = len(nodes)
    ends = sorted((t.ended, number[t]) for t in nodes if t.fresh and t.ok is not None)
    moment = {i: size + n for n, (_, i) in enumerate(ends)}
    after = defaultdict(list)
    n = -1
    for t in sorted((t for t in nodes if t.fresh), key=lambda t: t.began):
        while n + 1 < len(ends) and ends[n + 1][0] < t.began:
            n += 1
        if n >= 0:
            after[size + n].append(number[t])
    total = size + len(ends)
    sessions = defaultdict(list)
    for t in nodes:
        if t.ok is not None and t.what != "stale":
            sessions[t.session].append(t)
    for ts in sessions.values():
        ts.sort(key=lambda t: t.began)
        for a, b in zip(ts, ts[1:]):
            free[number[a]].setdefault(number[b], "session")

    # Each node twice: x (came by a step other than rw, or starts here) and x + total (came by rw, so no second rw may follow).
    def steps(x):
        base = x - total if x >= total else x
        if base >= size:
            if base + 1 < total:
                yield base + 1
            yield from after[base]
            return
        yield from free[base]
        if base in moment:
            yield moment[base]
        if x < total:
            for y in anti[base]:
                yield y + total

    group = _cycle(total * 2, steps)
    if group:
        problem("impossible order", _explain(group, steps, total, size, nodes, free, anti))
    return bad[:most] + ([f"and more: {dict(count)}"] if sum(count.values()) > len(bad[:most]) else [])


def _cycle(n, steps):
    """The smallest set of nodes that all reach each other (Tarjan, without recursion)."""
    index, low, on, stack, best, c = [0] * n, [0] * n, bytearray(n), [], None, 0
    for root in range(n):
        if index[root]:
            continue
        c += 1
        index[root] = low[root] = c
        stack.append(root)
        on[root] = 1
        work = [(root, iter(steps(root)))]
        while work:
            x, it = work[-1]
            for y in it:
                if not index[y]:
                    c += 1
                    index[y] = low[y] = c
                    stack.append(y)
                    on[y] = 1
                    work.append((y, iter(steps(y))))
                    break
                if on[y]:
                    low[x] = min(low[x], index[y])
            else:
                work.pop()
                if work:
                    low[work[-1][0]] = min(low[work[-1][0]], low[x])
                if low[x] == index[x]:
                    group = []
                    while True:
                        y = stack.pop()
                        on[y] = 0
                        group.append(y)
                        if y == x:
                            break
                    if len(group) > 1 and (best is None or len(group) < len(best)):
                        best = group
    return best


def _explain(group, steps, total, size, nodes, free, anti):
    """A shortest cycle through some node of the group, in words."""
    inside, best = set(group), None
    for start in group[:200]:
        came, queue = {start: None}, [start]
        for x in queue:
            back = False
            for y in steps(x):
                if y == start:
                    back = True
                    break
                if y in inside and y not in came:
                    came[y] = x
                    queue.append(y)
            if back:
                path = []
                while x is not None:
                    path.append(x)
                    x = came[x]
                path.reverse()
                if best is None or len(path) < len(best):
                    best = path
                break
    out = []
    for x, y in zip(best, best[1:] + best[:1]):
        a, b = x % total, y % total
        if a >= size:
            continue
        why = "rt" if b >= size else anti[a].get(b) if y >= total else free[a].get(b)
        out.append(f"{nodes[a]} --{why}-->")
    return " ".join(out[:8])


def self_test():
    """The checker must catch each anomaly and accept what snapshot isolation allows."""
    def t(n, ops, a=None, b=None, ok=True, **o):
        return Txn(n, a if a is not None else 0, b if b is not None else 100, ok, ops, **o)
    A, R = (lambda k, v: ("a", k, v)), (lambda k, *v: ("r", k, list(v)))
    cases = {
        "fine": ([t(1, [A("x", 1)]), t(2, [R("x", 1), A("x", 2)]), t(3, [R("x", 1, 2)])], {"x": [1, 2]}, None),
        "write skew is allowed": ([t(1, [R("x"), A("y", 1)]), t(2, [R("y"), A("x", 2)])], {"x": [2], "y": [1]}, None),
        "own writes": ([t(1, [A("x", 1)]), t(2, [R("x", 1), A("x", 2), R("x", 1, 2)])], {"x": [1, 2]}, None),
        "unknown but applied": ([t(1, [A("x", 1)], ok=None), t(2, [R("x", 1)])], {"x": [1]}, None),
        "unknown and not applied": ([t(1, [A("x", 1)], ok=None)], {}, None),
        "stale read that may be": ([t(1, [A("x", 1)], 0, 1), t(2, [R("x")], 2, 3, fresh=False)], {"x": [1]}, None),
        "lost update": ([t(1, [R("x"), A("x", 1)]), t(2, [R("x"), A("x", 2)])], {"x": [1, 2]}, "impossible order"),
        "lost": ([t(1, [A("x", 1)])], {"x": []}, "lost"),
        "aborted kept": ([t(1, [A("x", 1)], ok=False)], {"x": [1]}, "aborted write kept"),
        "undone, and saw a first try": ([t(1, [A("x", 1)]), t(2, [A("x", 2)], 0, 50), t(3, [R("x", 2), A("x", 3)], 0, 40, ok=None)], {"x": [1, 2]}, None),
        "aborted, and saw a first try": ([t(1, [A("x", 1)]), t(2, [A("x", 2)], 0, 50), t(3, [R("x", 2), A("x", 3)], 0, 40, ok=False)], {"x": [1, 2]}, None),
        "aborted, and saw a first try whose second got the same place": ([t(2, [A("x", 2)], 0, 50), t(3, [R("x", 2), A("x", 3)], 0, 20, ok=False), t(1, [R("x"), A("y", 1)], 30, 60)], {"x": [2], "y": [1]}, None),
        "aborted, but saw what was confirmed": ([t(2, [A("x", 2)], 0, 10), t(3, [R("x", 2), A("x", 3)], 0, 20, ok=False), t(1, [R("x"), A("y", 1)], 30, 60)], {"x": [2], "y": [1]}, "impossible order"),
        "undone, but the write was long confirmed": ([t(1, [A("x", 1)]), t(2, [A("x", 2)], 0, 5), t(3, [R("x", 2), A("x", 3)], 10, 40, ok=None)], {"x": [1, 2]}, "read what never was"),
        "confirmed, and saw a first try": ([t(1, [A("x", 1)]), t(2, [A("x", 2)], 0, 50), t(3, [R("x", 2)], 0, 40)], {"x": [1, 2]}, "read what never was"),
        "aborted read": ([t(1, [A("x", 1)], ok=False), t(2, [R("x", 1)])], {"x": []}, "read what never was"),
        "unconfirmed read of an unconfirmed write": ([t(1, [A("x", 1)], ok=None), t(2, [R("x", 1)], ok=None)], {}, None),
        "half applied": ([t(1, [A("x", 1), A("y", 2)], ok=None)], {"x": [1]}, "half applied"),
        "twice": ([t(1, [A("x", 1)])], {"x": [1, 1]}, "applied twice"),
        "middle seen": ([t(1, [A("x", 1), A("x", 2)]), t(2, [R("x", 1)])], {"x": [1, 2]}, "half a transaction seen"),
        "not repeatable": ([t(1, [A("x", 1)]), t(2, [R("x"), R("x", 1)])], {"x": [1]}, "read changed"),
        "own write missing": ([t(1, [A("x", 1), R("x")])], {"x": [1]}, "own write not seen"),
        "fractured read": ([t(1, [A("x", 1), A("y", 2)]), t(2, [R("x", 1), R("y")])], {"x": [1], "y": [2]}, "impossible order"),
        "readers disagree": ([t(1, [A("x", 1)]), t(2, [A("y", 2)]), t(3, [R("x", 1), R("y")]), t(4, [R("x"), R("y", 2)])], {"x": [1], "y": [2]}, "impossible order"),
        "circular reads": ([t(1, [A("x", 1), R("y", 2)]), t(2, [A("y", 2), R("x", 1)])], {"x": [1], "y": [2]}, "impossible order"),
        "stale": ([t(1, [A("x", 1)], 0, 1), t(2, [R("x")], 2, 3)], {"x": [1]}, "impossible order"),
        "session goes back": ([t(1, [A("x", 1)], 0, 9), t(2, [R("x", 1)], 1, 2, fresh=False), t(2, [R("x")], 3, 4, fresh=False)], {"x": [1]}, "impossible order"),
    }
    for name, (h, f, want) in cases.items():
        got = check(h, f)
        assert (not got) if want is None else any(g.startswith(want) for g in got), f"the checker is wrong about '{name}': {got}"
    return len(cases)


if __name__ == "__main__":
    print(self_test(), "histories judged correctly")
