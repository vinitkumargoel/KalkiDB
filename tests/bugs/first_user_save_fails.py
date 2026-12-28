"""A first createUser that cannot be saved must leave it possible to make the first user."""
from lab import *

s = Server("--auth")


def make(**more):
    try:
        s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"], **more)
        return 0, ""
    except pymongo.errors.OperationFailure as e:
        return e.code, e.details["errmsg"]


def deep(n):
    x = {}
    for _ in range(n):
        x = {"a": x}
    return x


# customData that is shallow enough for a message and too deep for the catalog: the save fails
for n in range(250, 150, -1):
    r = make(customData=deep(n))
    if r[0] == 15 and "stored" in r[1]:
        break
    if r[0] in (0, 13):
        setup(f"depth {n}: {r}")
else:
    setup("no depth at which the save fails")
r = make()
print("then", r)
verdict(r[0] != 0, "the first user cannot be made any more" if r[0] else "the first user can still be made")
