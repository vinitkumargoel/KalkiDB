"""What a move of a chunk leaves to be cleaned up is cleaned up in the collection that it was about: a new one that gets the name meanwhile keeps all of its documents, also if the move was called off or a member hangs."""
import signal
from lab import *
from door_lab import check, done

MAJORITY = pymongo.WriteConcern("majority")


def fill(c):
    c.r.u.get_collection("x", write_concern=MAJORITY).insert_many([{"_id": i, "k": i, "g": -i} for i in range(2000)])


def steady(c, what, seconds=8):
    """The collection has all it was given, now and for as long as the clean-up could come."""
    end, least = time.time() + seconds, 2000
    while time.time() < end and least == 2000:
        n = attempt(c.r.u.x.count_documents, {})
        least = n if isinstance(n, str) or n < least else least
        time.sleep(.05)
    check(least == 2000, f"{what}: {least} of 2000")


with Cluster(2, 1, 3, "--setParameter", "orphanCleanupDelaySecs=3") as c:
    a = c.r.admin
    a.command("balancerStop")
    a.command("enableSharding", "u", primaryShard="s0")

    def start():
        a.command("shardCollection", "u.x", key={"k": 1})
        a.command("split", "u.x", middle={"k": 1000})
        fill(c)

    hangs = c.servers["s0b"].p
    for what in ("dropped and made again", "sharded by another key"):
        start()
        a.command("moveChunk", "u.x", find={"k": 5000}, to="s1")
        time.sleep(2.4)
        hangs.send_signal(signal.SIGSTOP)
        time.sleep(.3)
        if what.startswith("dropped"):
            c.r.u.x.drop()
            a.command("shardCollection", "u.x", key={"k": 1})
            fill(c)
        else:
            a.command("reshardCollection", "u.x", key={"g": 1}, numInitialChunks=2)
        steady(c, f"after a move, {what}")
        hangs.send_signal(signal.SIGCONT)
        c.r.u.x.drop()

    start()
    a.command("moveChunk", "u.x", find={"k": 5000}, to="s1")
    time.sleep(5)
    hangs.send_signal(signal.SIGSTOP)
    print("called off:", attempt(a.command, "moveChunk", "u.x", find={"k": 5000}, to="s0", maxTimeMS=500))
    c.r.u.x.drop()
    a.command("shardCollection", "u.x", key={"k": 1})
    fill(c)
    steady(c, "after a move that was called off")
    hangs.send_signal(signal.SIGCONT)
done()
