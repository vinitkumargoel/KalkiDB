"""Stands between an application and MongoDB, sends every command to our server too, and compares the answers.
usage: shadow.py --listen 27017 --mongodb 27018 --ours 27019 [--out differences.jsonl]

The application talks to MongoDB and notices nothing. Both servers have to begin with the same data and need no sign-in.
Commands run one after the other, so that both servers see the same order. Each kind of difference is written once, with the
command that showed it; on SIGTERM or SIGINT a summary goes to standard output. Not compared: what only describes the server
(statistics, plans), change streams and other cursors that wait, whose batches depend on time, and what follows from ids made by the server."""
import argparse, collections, json, os, re, signal, socket, struct, sys, threading, time
import bson
sys.path[:0] = [os.path.join(os.path.dirname(os.path.abspath(__file__)), "../harness")]
from lib import documents, only_order, text, tidy  # noqa: E402
from wire import CODEC  # noqa: E402

OP_REPLY, OP_QUERY, OP_MSG = 1, 2004, 2013
HELLO = {"hello", "ismaster", "isMaster"}
# what an application asks about the server itself
ABOUT = {"serverStatus", "buildInfo", "buildinfo", "hostInfo", "getCmdLineOpts", "getLog", "replSetGetStatus", "replSetGetConfig", "connPoolStats", "top", "dbStats", "dbstats", "collStats", "collstats", "listDatabases", "currentOp",
         "getParameter", "connectionStatus", "explain", "validate", "features", "listCommands", "whatsmyuri", "getFreeMonitoringStatus", "atlasVersion", "startSession", "dataSize"}


def receive(s, n):
    b = bytearray()
    while len(b) < n:
        d = s.recv(min(n - len(b), 1 << 20))
        if not d:
            raise ConnectionError
        b += d
    return bytes(b)


def message(s):
    head = receive(s, 16)
    size, rid, to, op = struct.unpack("<iiii", head)
    return rid, op, receive(s, size - 16)


def read_msg(body):
    """The flags of an OP_MSG and its command as one document."""
    flags, at, end, cmd, seqs = struct.unpack_from("<I", body)[0], 4, len(body), None, {}
    if flags & 1:
        end -= 4  # a checksum
    while at < end:
        kind = body[at]
        at += 1
        n = struct.unpack_from("<i", body, at)[0]
        if kind == 0:
            cmd = bson.decode(body[at:at + n], codec_options=CODEC)
        else:
            z = body.index(b"\0", at + 4)
            seqs[body[at + 4:z].decode()] = bson.decode_all(body[z + 1:at + n], CODEC)
        at += n
    return flags, {**cmd, **seqs}


def msg(cmd, rid=0, to=0, flags=0):
    body = struct.pack("<IB", flags, 0) + bson.encode(cmd, codec_options=CODEC)
    return struct.pack("<iiii", 16 + len(body), rid, to, OP_MSG) + body


class Shadow:
    def __init__(self, o):
        self.o, self.cursors, self.waits, self.order = o, {}, set(), threading.Lock()
        self.counts, self.seen, self.guard = collections.Counter(), collections.Counter(), threading.Lock()
        self.commands = collections.Counter()
        self.out = open(o.out, "w") if o.out else None

    def ask(self, s, data, answer=True):
        s.sendall(data)
        if answer:
            _, op, body = message(s)
            return read_msg(body)[1]

    # ---- what our server gets instead ----

    def translated(self, cmd, theirs):
        """The command for our server: with its own cursor ids, without MongoDB's clock, and with the ids that MongoDB made up."""
        c = dict(cmd)
        c.pop("$clusterTime", None)
        name = next(iter(c))
        if isinstance(c.get("readConcern"), dict):
            c["readConcern"] = {k: v for k, v in c["readConcern"].items() if k not in ("afterClusterTime", "atClusterTime")}
            if not c["readConcern"]:
                del c["readConcern"]
        if name == "getMore":
            c["getMore"] = bson.Int64(self.cursors.get(c["getMore"], c["getMore"]))
        elif name == "killCursors":
            c["cursors"] = [bson.Int64(self.cursors.get(x, x)) for x in c["cursors"]]
        elif name == "update" and theirs.get("upserted"):
            c["updates"] = [dict(u) for u in c["updates"]]
            for u in theirs["upserted"]:
                s = c["updates"][u["index"]]
                s["u"] = self.with_id(s["u"], s["q"], u["_id"])
        elif name in ("findAndModify", "findandmodify") and "upserted" in (theirs.get("lastErrorObject") or {}):
            c["update"] = self.with_id(c["update"], c.get("query") or {}, theirs["lastErrorObject"]["upserted"])
        return c

    @staticmethod
    def with_id(u, q, made):
        if not isinstance(made, bson.ObjectId) or "_id" in q:
            return u
        if isinstance(u, list):
            return u + [{"$set": {"_id": made}}]
        if not next(iter(u), "$").startswith("$"):
            return u if "_id" in u else {"_id": made, **u}
        if any("_id" in f for f in u.values() if isinstance(f, dict)):
            return u
        return {**u, "$setOnInsert": {"_id": made, **u.get("$setOnInsert", {})}}

    # ---- comparing ----

    def compare(self, cmd, theirs, ours, name):
        self.commands[name] += 1
        if name in ABOUT or name == "aggregate" and re.search(r"'\$(collStats|indexStats|currentOp|changeStream|sample|listSessions|planCacheStats)'", str(cmd["pipeline"])[:300]):
            if (theirs.get("ok") == 1) == (ours.get("ok") == 1):
                self.counts["only whether it worked"] += 1
                return
        for r in (theirs, ours):
            for d in documents(r) or [] if name in ("listCollections", "listIndexes") else []:
                if isinstance(d.get("info"), dict):
                    d["info"].pop("uuid", None)
        a, b = tidy(ours, {}), tidy(theirs, {})
        if a == b:
            self.counts["same"] += 1
            return
        kind = "different"
        sort = "sort" in cmd or "$sort" in str(cmd.get("pipeline", ""))
        if a.kind == b.kind == "ok" and only_order(a, b):
            kind = "order of fields"
        elif a.kind == b.kind == "ok" and isinstance(documents(ours), list) and not sort and tidy(ours, {"unordered": True}) == tidy(theirs, {"unordered": True}):
            kind = "order of documents"
        elif a.kind != b.kind:
            kind = f"ours {a.kind}, MongoDB {b.kind}"
        self.counts[kind] += 1
        # one report for each kind of command: its operators and fields, without the values
        shape = f"{name} {kind} {ours.get('code')} {theirs.get('code')} " + re.sub(r"ObjectId\([^)]*\)|\"[^\"]*\"|\b[0-9.]+L?\b|\[[^\[\]{}]*\]", "?", text({k: v for k, v in cmd.items() if k not in ("lsid", "txnNumber", "documents")}))[:1500]
        with self.guard:
            self.seen[shape] += 1
            if self.seen[shape] == 1 and self.out:
                shown = {k: v for k, v in cmd.items() if k not in ("$clusterTime",)}
                self.out.write(json.dumps({"kind": kind, "command": text(shown)[:6000], "ours": str(a)[:3000] + " " + str(ours.get("errmsg", "")), "mongodb": str(b)[:3000] + " " + str(theirs.get("errmsg", ""))}, ensure_ascii=False) + "\n")
                self.out.flush()

    # ---- connections ----

    def serve(self, c):
        a = b = None
        try:
            a, b = (socket.create_connection(("127.0.0.1", p)) for p in (self.o.mongodb, self.o.ours))
            for s in (a, b, c):
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            while True:
                rid, op, body = message(c)
                if op == OP_QUERY:
                    self.legacy(a, b, c, rid, body)
                elif op == OP_MSG:
                    self.command(a, b, c, rid, *read_msg(body))
                else:
                    raise ConnectionError(f"opcode {op}")
        except (OSError, ConnectionError):
            pass
        finally:
            for s in (a, b, c):
                if s:
                    s.close()

    def hello(self, r):
        """MongoDB's answer, with this program's address in the place of the server's."""
        if "me" in r:
            me = f"{self.o.host}:{self.o.listen}"
            r = {**r, "hosts": [me], "me": me, "primary": me}
        r.pop("compression", None)
        return r

    def legacy(self, a, b, c, rid, body):
        """Drivers say hello in the old format first."""
        z = body.index(b"\0", 4)
        cmd = bson.decode_all(body[z + 9:], CODEC)[0]
        cmd = cmd.get("$query", cmd)
        cmd = {k: v for k, v in cmd.items() if k != "compression"}
        r = self.hello(self.ask(a, msg({**cmd, "$db": "admin"})))
        self.ask(b, msg({**cmd, "$db": "admin"}))
        data = struct.pack("<iqii", 8, 0, 0, 1) + bson.encode(r, codec_options=CODEC)
        c.sendall(struct.pack("<iiii", 16 + len(data), 0, rid, OP_REPLY) + data)

    def command(self, a, b, c, rid, flags, cmd):
        name = next(iter(cmd))
        if name in HELLO:
            cmd.pop("compression", None)
            if "topologyVersion" in cmd:  # it waits for news
                r = self.ask(a, msg(cmd))
            else:
                r = self.ask(a, msg(cmd))
                self.ask(b, msg({k: v for k, v in cmd.items() if k != "$clusterTime"}))
            c.sendall(msg(self.hello(r), to=rid))
            return
        silent = bool(flags & 2)
        waits = name == "getMore" and cmd["getMore"] in self.waits
        # a write may have to wait for a transaction of another connection, so the lock is not held for ever
        held = not waits and self.order.acquire(timeout=3)
        try:
            theirs = self.ask(a, msg(cmd))
            if waits:
                b.settimeout(60)
            ours = self.ask(b, msg(self.translated(cmd, theirs)))
        finally:
            if held:
                self.order.release()
        for x, y in [(theirs.get("cursor"), ours.get("cursor"))]:
            if isinstance(x, dict) and isinstance(y, dict) and x.get("id") and name != "getMore":
                self.cursors[x["id"]] = y.get("id", 0)
                if cmd.get("tailable") or "$changeStream" in str(cmd.get("pipeline", ""))[:200]:
                    self.waits.add(x["id"])
        if not waits:
            self.compare(cmd, theirs, ours, name)
        if not silent:
            c.sendall(msg(theirs, to=rid))

    def run(self):
        with socket.create_server(("0.0.0.0", self.o.listen), backlog=512) as s:
            while True:
                c, _ = s.accept()
                threading.Thread(target=self.serve, args=(c,), daemon=True).start()

    def summary(self, *_):
        print(json.dumps({"commands": dict(self.commands.most_common()), "answers": dict(self.counts.most_common()), "kinds of difference": len(self.seen)}), flush=True)
        os._exit(0)


if __name__ == "__main__":
    p = argparse.ArgumentParser(usage=__doc__)
    p.add_argument("--listen", type=int, required=True)
    p.add_argument("--mongodb", type=int, required=True)
    p.add_argument("--ours", type=int, required=True)
    p.add_argument("--host", default="127.0.0.1", help="the name under which the application reaches this program")
    p.add_argument("--out", help="a file for the differences")
    s = Shadow(p.parse_args())
    for n in (signal.SIGTERM, signal.SIGINT):
        signal.signal(n, s.summary)
    s.run()
