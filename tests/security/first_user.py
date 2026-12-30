#!/usr/bin/env python3
"""What a server with --auth allows before it has a user, and right after: every row starts an empty server of both kinds.
usage: first_user.py [--show] [--binary target/release/kalkidb]

Without any user, a connection from the same machine may make the first one and nothing else. That door must close behind it.
Prints one JSON object per row and exits with 1 if one differs from MongoDB."""
import argparse
import concurrent.futures
import json
import os
import shutil
import signal
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "../harness"))
import bson
import servers
from common.wire import Lost, Refused, Wire

ROOT = {"createUser": "boss", "pwd": "pw", "roles": ["root"], "$db": "admin"}
SECOND = {**ROOT, "createUser": "second"}
WEAK = {"createUser": "weak", "pwd": "pw", "roles": [], "$db": "admin"}
FIND, ADD, SHOW = {"find": "c", "$db": "t"}, {"insert": "c", "documents": [{}], "$db": "t"}, {"usersInfo": 1, "$db": "admin"}
ROLE = {"createRole": "r", "privileges": [], "roles": ["root"], "$db": "admin"}
NEW, IN, RESTART = "new connection", "sign in", "restart"

ROWS = {   # name: steps; a step is a command, a new connection, a sign-in with (user, password, database), or a restart
    "reading, writing and looking around": [FIND, ADD, SHOW, {"listDatabases": 1, "$db": "admin"}, {"ping": 1, "$db": "admin"}, {"serverStatus": 1, "$db": "admin"}, {"getParameter": "*", "$db": "admin"}, {"getCmdLineOpts": 1, "$db": "admin"}, {"dropDatabase": 1, "$db": "t"}],
    "stopping the server": [{"shutdown": 1, "$db": "admin"}, NEW, {"ping": 1, "$db": "admin"}],
    "the first user, then a second one": [ROOT, SECOND, NEW, SECOND, SHOW, FIND],
    "the first user, then signing in on the same connection": [ROOT, (IN, "boss", "pw", "admin"), SECOND, SHOW, ADD],
    "the first user, then a wrong password": [ROOT, (IN, "boss", "nope", "admin"), SHOW],
    "a first user without rights": [WEAK, NEW, SECOND, (IN, "weak", "pw", "admin"), SECOND, FIND],
    "a first user in another database": [{**ROOT, "$db": "t", "roles": [{"role": "root", "db": "admin"}]}, NEW, SECOND, (IN, "boss", "pw", "t"), SECOND],
    "a first user in $external": [{"createUser": "CN=x", "roles": [{"role": "root", "db": "admin"}], "$db": "$external"}, NEW, SECOND],
    "a first user that is refused": [{**ROOT, "roles": ["nope"]}, {**ROOT, "pwd": ""}, ROOT, NEW, SECOND],
    "a role first": [ROLE, ROLE, NEW, ROLE, ROOT, NEW, SECOND],
    "a role, then its use by the first user": [ROLE, {**ROOT, "roles": ["r"]}, (IN, "boss", "pw", "admin"), SHOW, ADD],
    "changing and removing before there is a user": [{"updateUser": "boss", "pwd": "x", "$db": "admin"}, {"dropUser": "boss", "$db": "admin"}, {"dropAllUsersFromDatabase": 1, "$db": "admin"}, {"grantRolesToUser": "boss", "roles": ["root"], "$db": "admin"}, {"dropRole": "r", "$db": "admin"}, {"grantRolesToRole": "r", "roles": ["root"], "$db": "admin"}],
    "writing the user by hand": [{"insert": "system.users", "documents": [{"_id": "admin.boss", "user": "boss", "db": "admin", "credentials": {}, "roles": []}], "$db": "admin"}, {"find": "system.users", "$db": "admin"}, {"find": "system.version", "$db": "admin"}],
    "with a transaction or a cursor": [{"aggregate": 1, "pipeline": [{"$currentOp": {}}], "cursor": {}, "$db": "admin"}, {"aggregate": 1, "pipeline": [{"$listLocalSessions": {}}], "cursor": {}, "$db": "admin"}, {"startSession": 1, "$db": "admin"}],
    "sessions of nobody": [*({c: [{"id": bson.Binary(bytes(16), 4)}], "$db": "admin"} for c in ("refreshSessions", "endSessions", "killSessions")), ROOT, {"startSession": 1, "$db": "admin"}, (IN, "boss", "pw", "admin"), {"startSession": 1, "$db": "admin"}, {"aggregate": 1, "pipeline": [{"$listLocalSessions": {}}], "cursor": {}, "$db": "admin"}],
    "the last user removed": [ROOT, (IN, "boss", "pw", "admin"), {"dropUser": "boss", "$db": "admin"}, SECOND, NEW, SECOND, SHOW],
    "the last user removed, then a restart": [ROOT, (IN, "boss", "pw", "admin"), {"dropUser": "boss", "$db": "admin"}, RESTART, SECOND, NEW, SHOW, (IN, "second", "pw", "admin"), SHOW],
    "a restart after the first user": [ROOT, RESTART, SECOND, SHOW, (IN, "boss", "pw", "admin"), SECOND],
    "a connection that was open before the first user": [{"ping": 1, "$db": "admin"}, "other: first user", SECOND, SHOW, FIND],
}
ROWS = {(k, ()): v for k, v in ROWS.items()}
CLOSED = ("--setParameter", "enableLocalhostAuthBypass=false")
ROWS.update({(f"without the exception for this machine: {k}", CLOSED): v for k, v in {"the first user": [ROOT, ROLE, FIND, SHOW], "a role first": [ROLE, ROOT]}.items()})
FREE = ("--transitionToAuth",)
ROWS.update({(f"while moving to sign-in: {k}", FREE): v for k, v in {"the first user": [ADD, ROOT, SECOND, NEW, ADD, SHOW], "a wrong password": [ROOT, (IN, "boss", "nope", "admin"), ADD]}.items()})


def run(process, steps):
    """What each step gives: ok, or the number of the error."""
    link, out = Wire(process.port), []
    for s in steps:
        try:
            if s == NEW:
                link = Wire(process.port)
            elif s == RESTART:
                process.restart("clean")
                link = Wire(process.port)
            elif s == "other: first user":
                out.append(Wire(process.port).run(ROOT).get("code", "ok"))
            elif isinstance(s, tuple) and s[0] == IN:
                link.sign_in(*s[1:])
                out.append("signed in")
            else:
                out.append(link.run(s).get("code", "ok"))
        except Refused as e:
            out.append(f"no sign-in: {e.reply.get('code')}")
            link = Wire(process.port)
        except Lost:
            out.append("closed")
    return out


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb"))
    p.add_argument("--show", action="store_true", help="also show the differences on stderr")
    args = p.parse_args()
    binary = os.path.abspath(args.binary)
    lab, failed = servers.Lab(binary), 0

    def side(ours, options, steps):
        try:
            s = lab.add("ours", [binary, "--dbpath", "{data}", "--port", "{port}", *options]) if ours else lab.mongod("mongodb", *options)
        except SystemExit:
            return "does not start"
        try:
            return run(s, steps)
        finally:
            s.stop(signal.SIGKILL)
            shutil.rmtree(s.home, ignore_errors=True)

    def row(item):
        (_, more), steps = item
        return [side(ours, ("--auth", *more), steps) for ours in (True, False)]
    try:
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            for (name, _), (ours, real) in zip(ROWS, pool.map(row, ROWS.items())):
                failed += ours != real
                print(json.dumps({"id": f"first user / {name}", "area": "Users and security", "feature": "Access control (--auth)", "status": "pass" if ours == real else "fail",
                                  "detail": "" if ours == real else f"ours: {ours}; MongoDB: {real}"}), flush=True)
                if args.show and ours != real:
                    print(f"{name}\n  ours:    {ours}\n  MongoDB: {real}", file=sys.stderr)
    finally:
        lab.close()
    print(f"{len(ROWS) - failed} of {len(ROWS)} rows agree with MongoDB", file=sys.stderr)
    sys.exit(failed > 0)


if __name__ == "__main__":
    main()
