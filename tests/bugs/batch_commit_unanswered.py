"""`batch --transaction` doesn't say that a transaction was not committed when the answer to its commit was lost: it asks again, and if that gives
no answer either it says that it is not known."""
import json
from lab import *

s, = replset(1)
s.c.shop.create_collection("t")


def between(lose):
    """A way to the server on which the answers to the first `lose` commits are lost."""
    lost, door = [0], socket.create_server(("127.0.0.1", 0))

    def whole(a):
        head = b""
        while len(head) < 4:
            d = a.recv(4 - len(head))
            if not d:
                raise OSError("over")
            head += d
        n, b = struct.unpack("<i", head)[0], head
        while len(b) < n:
            d = a.recv(n - len(b))
            if not d:
                raise OSError("over")
            b += d
        return b

    def serve(a):
        b = socket.create_connection(("127.0.0.1", s.port))
        try:
            while True:
                m = whole(a)
                b.sendall(m)
                r = whole(b)
                if b"commitTransaction" in m and lost[0] < lose:
                    lost[0] += 1
                    return
                a.sendall(r)
        except OSError:
            pass
        finally:
            a.close()
            b.close()

    def accept():
        while True:
            threading.Thread(target=serve, args=(door.accept()[0],), daemon=True).start()
    threading.Thread(target=accept, daemon=True).start()
    return door.getsockname()[1]


bad = []
for lose in (0, 1, 9):
    p = between(lose)
    r = subprocess.run([PROGRAM, "batch", json.dumps([{"insert": "t", "documents": [{"_id": lose}]}]), "--transaction"], env={**os.environ, "KALKIDB_URI": f"mongodb://127.0.0.1:{p}/shop?directConnection=true"}, capture_output=True, text=True, timeout=60)
    print(lose, r.returncode, r.stdout, r.stderr)
    there = s.c.shop.t.count_documents({"_id": lose})
    if not there:
        setup("the transaction did not get through")
    try:
        said = json.loads(r.stdout).get("committed", "nothing")
    except ValueError:
        setup(f"no answer: {r.stdout}{r.stderr}")
    if said is not (None if lose == 9 else True):
        bad.append(f"with {lose} answers lost it says {said}")
    if (r.returncode == 0) != (lose < 9) or lose == 9 and "not known" not in r.stdout + r.stderr:
        bad.append(f"with {lose} answers lost: {r.returncode} {r.stderr}")
verdict(bool(bad), "; ".join(bad) if bad else "it says what it knows")
