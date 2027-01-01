"""Taking back a key is not reported as done when it has reached no majority of the members."""
from guarded import *

s = [Server("--replSet", "rs0", "--keyFile", key_file()) for _ in range(3)]
initiate(s, settings={"electionTimeoutMillis": 30000})
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
root = sign(s[0])
made = {"manageS3Keys": root.admin.command("manageS3Keys", "create", label="k", access=[{"bucket": "bkt", "level": "read"}]),
        "manageApiKeys": root.admin.command("manageApiKeys", "create", label="k", access=[{"db": "app", "level": "read"}])}
time.sleep(1)
for m in s[1:]:
    m.p.send_signal(signal.SIGSTOP)
bad, said = [], {}


def stop(command, k):
    said[command] = attempt(sign(s[0]).admin.command, command, "update" if "S3" in command else "stop", id=k["id"], **({"stopped": True} if "S3" in command else {}))


ts = [threading.Thread(target=stop, args=x, daemon=True) for x in made.items()]
[t.start() for t in ts]
[t.join(45) for t in ts]   # (without an answer nobody thinks that it is done)
for m in s[1:]:
    m.p.send_signal(signal.SIGCONT)
for command in made:
    print(command, said.get(command, "no answer"))
    if isinstance(said.get(command), dict):
        bad.append(f"{command} says that it is done")
verdict(bool(bad), "; ".join(bad) if bad else "it is not called done", dead_ok=True)
