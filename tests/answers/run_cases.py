#!/usr/bin/env python3
"""Runs the cases of tests/answers/cases on KalkiDB and on MongoDB, which it downloads, and shows each answer that differs.

    python3 tests/answers/run_cases.py                          all of them on target/release/kalkidb
    python3 tests/answers/run_cases.py dates regex --show 20    some of them; how many differences of each to show, 3 if not said
    --binary <program>, --jobs <files at the same time>
    --json now.json --against before.json                       keeps what differs, and shows only what did not differ in an earlier run

A file has DATA, the documents of each collection, maybe SETUP(db), which makes indexes and the like, and CASES. A case is
  [stages]                       a pipeline on the first collection of DATA
  (collection, [stages])         a pipeline on this one
  (collection, {"find": filter, "sort": ...}), or {"aggregate": ...} in the place of "find"
  {...} or {"command": {...}}    a command as it is
  function(db)                   anything: what it returns or raises is the answer
Values, their types, the order of fields and documents, and errors with their texts must be the same. Some always differ, where
MongoDB contradicts itself or tells about its files: to test a change, compare with an earlier version of KalkiDB by --json and --against. Then
it exits with 1 if an answer differs that did not before, by more than an error's text or an order that nobody asked for. Needs Linux on x86-64 and pymongo."""
import argparse, collections, concurrent.futures, importlib.util, json, os, sys, time, traceback
import bson, pymongo
from bson import Timestamp
from pymongo.errors import OperationFailure, PyMongoError

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [os.path.dirname(HERE), f"{HERE}/../harness"]
import lib  # noqa: E402
from common.wire import CODEC, Lost, Wire  # noqa: E402
from servers import Lab  # noqa: E402

FOLDER = f"{HERE}/cases"
LARGE = 100_000   # documents in a batch, so that there is only one


def load(name):
    spec = importlib.util.spec_from_file_location("cases_" + name, f"{FOLDER}/{name}.py")
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


def as_command(case, first):
    """A case as the command that it stands for."""
    if isinstance(case, dict):
        return case.get("command", case)
    on, what = case if isinstance(case, tuple) else (first, case)
    if isinstance(what, dict) and "find" not in what:
        return what
    if isinstance(what, dict):
        return {"find": on, "filter": what["find"], "batchSize": LARGE, **{k: v for k, v in what.items() if k != "find"}}
    return {"aggregate": on, "pipeline": what, "cursor": {"batchSize": LARGE}}


def dated(doc, now):
    """The document with this time where a server would fill in its own, which may be a second later on the other one."""
    return type(doc)((k, now if type(v) is Timestamp and (v.time, v.inc) == (0, 0) else v) for k, v in doc.items()) if isinstance(doc, dict) else doc


class Side:
    """One server with the documents of one file."""

    def __init__(self, port, m, name, now):
        self.port, self.name = port, name
        self.client = pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=20000)
        self.db = self.client.get_database(name, codec_options=CODEC)
        self.client.drop_database(name)
        for c, docs in m.DATA.items():
            self.db.create_collection(c)
            for i in range(0, len(docs), 1000):
                self.db[c].insert_many([dated(d, now) for d in docs[i:i + 1000]])
        if hasattr(m, "SETUP"):
            m.SETUP(self.db)
        self.wire = Wire(port)

    def answer(self, case, first):
        """(kind, text, the error's text). The kind is ok, refused or lost."""
        if not callable(case):
            try:
                reply = self.wire.run({**as_command(case, first), "$db": self.name})
            except Lost as e:
                self.wire = Wire(self.port)
                return "lost", str(e), ""
            except bson.errors.InvalidDocument as e:   # nothing that a client can send
                return "failed", str(e), ""
            a = lib.tidy(reply, {})
            return a.kind, a.value.replace(f":{self.port}\"", ":port\""), getattr(a, "message", "")
        try:
            return "ok", lib.text(case(self.db), lib.UNSTABLE), ""
        except OperationFailure as e:
            return "refused", f"code {e.code}", str((e.details or {}).get("errmsg"))
        except (PyMongoError, bson.errors.BSONError) as e:
            return "failed", type(e).__name__, str(e)

    def close(self):
        self.client.drop_database(self.name)
        self.client.close()
        self.wire.close()


def in_any_order(text):
    return "".join(sorted(text))


def how(a, b):
    """What differs between two answers: None, "text of the error", "order" or "answer"."""
    if a == b:
        return None
    if a[:2] == b[:2]:
        return "text of the error"
    return "order" if a[0] == b[0] == "ok" and in_any_order(a[1]) == in_any_order(b[1]) else "answer"


def run(name, ports):
    """Gives (name, number of cases, [(what differs, the case, our answer, MongoDB's)])."""
    m = load(name)
    first, found = next(iter(m.DATA), "c"), []
    now = Timestamp(int(time.time()), 1)
    sides = [Side(p, m, "cases_" + name, now) for p in ports]
    for case in m.CASES:
        ours, real = (s.answer(case, first) for s in sides)
        if what := how(ours, real):
            asked = f"{case.__name__}()" if callable(case) else str(as_command(case, first))
            found.append((what, asked, " ".join(ours), " ".join(real)))
    for s in sides:
        s.close()
    return name, len(m.CASES), found


def arguments():
    p = argparse.ArgumentParser(usage=__doc__.replace("%", "%%"))
    p.add_argument("names", nargs="*")
    p.add_argument("--binary", default=f"{HERE}/../../target/release/kalkidb")
    p.add_argument("--jobs", type=int, default=os.cpu_count())
    p.add_argument("--show", type=int, default=3)
    p.add_argument("--json")
    p.add_argument("--against")
    o = p.parse_args()
    there = sorted(f[:-3] for f in os.listdir(FOLDER) if f.endswith(".py"))
    if unknown := set(o.names) - set(there):
        p.error(f"no file {', '.join(unknown)} in {FOLDER}")
    o.names = o.names or there
    return o


def show(name, n, found, most, same):
    counts = collections.Counter(what for what, *_ in found)
    print(f"{name}: {n} cases, " + (", ".join(f"the {k} differs in {v}" for k, v in counts.items()) or same))
    for kind in counts:
        for what, asked, ours, real in [x for x in found if x[0] == kind][:most]:
            print(f"  the {what} differs: {asked[:600]}\n    KalkiDB  {ours[:600]}\n    MongoDB  {real[:600]}")
    sys.stdout.flush()


def main():
    o = arguments()
    before = set()
    if o.against:
        with open(o.against) as f:
            before = {tuple(x) for x in json.load(f)}
    lab, bad, broken, total, differ = Lab(os.path.abspath(o.binary)), 0, 0, 0, []
    try:
        pair = lab.pair("single")
        ports = pair.ours.port, pair.real.port
        with concurrent.futures.ProcessPoolExecutor(o.jobs) as pool:
            waiting = {pool.submit(run, n, ports): n for n in o.names}
            for f in concurrent.futures.as_completed(waiting):
                try:
                    name, n, found = f.result()
                except Exception:
                    broken += 1
                    print(f"{waiting[f]}: did not run\n{traceback.format_exc()}", flush=True)
                    continue
                total += n
                differ += [(name, what, asked) for what, asked, *_ in found]
                found = [x for x in found if (name, *x[:2]) not in before]
                bad += sum(what == "answer" for what, *_ in found)
                show(name, n, found, o.show, "nothing new" if o.against else "all the same")
    finally:
        lab.close()
    if o.json:
        with open(o.json, "w") as f:
            json.dump(differ, f)
    print(f"{total} cases, {bad} answers differ" + (" that did not before" if o.against else "") + (f", {broken} files did not run" if broken else ""))
    return broken > 0 or bool(o.against and bad)


if __name__ == "__main__":
    sys.exit(main())
