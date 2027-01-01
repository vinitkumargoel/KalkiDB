"""Replica sets whose members have all doors, for the tests of what happens there while members fail. No test by itself."""
from guarded import *
from door_lab import check, done
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import agents, dashboard


def members(**settings):
    all_ = []
    for _ in range(3):
        d = {n: port() for n in ("dashboard", "mcp", "http", "metrics")}
        s = Server("--replSet", "rs0", "--keyFile", key_file(), *[x for n, p in d.items() for x in (f"--{n}", f"127.0.0.1:{p}")])
        s.door = d
        all_.append(s)
    initiate(all_, settings={"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 500, **settings})
    all_[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
    sign(all_[0]).shop.o.with_options(write_concern=pymongo.WriteConcern(3)).insert_many([{"_id": i, "n": 0} for i in range(30)])
    return all_


def web(s, user="root"):
    w = dashboard.Web(s.door["dashboard"])
    w.said = w.sign_in(user, "pw")
    return w


def lock(s):
    sign(s).admin.command("fsync", lock=True)


def unlock(s):
    sign(s).admin.command("fsyncUnlock")


def leads(all_):
    return until(lambda: next((s for s in all_ if s.p.poll() is None and primary(s)), None), 40)
