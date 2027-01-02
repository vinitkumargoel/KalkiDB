"""The copy of a bucket is right in the end, also when something between the servers held a request back and delivers it long after its sender has gone."""
from s3_lab import *

a, b = Files("--bucketCopiesTo", "127.0.0.1"), Files()
holds, held, go = [False], [], threading.Event()


def carry(c):
    """One connection to the other server. A file that comes while `holds` is set is delivered only after `go`."""
    try:
        there = socket.create_connection(("127.0.0.1", b.at))

        def back():
            try:
                while d := there.recv(1 << 16):
                    c.sendall(d)
            except OSError:
                pass
        threading.Thread(target=back, daemon=True).start()
        while d := c.recv(1 << 16):
            if holds[0] and d.startswith(b"PUT /dst/"):
                size = int(d.lower().split(b"content-length: ")[1].split(b"\r\n")[0]) + d.index(b"\r\n\r\n") + 4
                while len(d) < size:
                    d += c.recv(1 << 16) or setup("half a file")
                held.append(d[9:20])
                go.wait()
            there.sendall(d)
    except OSError:
        pass


def doors():
    while True:
        threading.Thread(target=carry, args=(door.accept()[0],), daemon=True).start()


door = socket.create_server(("127.0.0.1", 0), backlog=100)
threading.Thread(target=doors, daemon=True).start()
a.s3.create_bucket(Bucket="src")
b.s3.create_bucket(Bucket="dst")
k = b.key({"bucket": "dst", "level": "manage"})
a.a.command("manageBucketCopies", "create", bucket="src", url=f"http://127.0.0.1:{door.getsockname()[1]}", to="dst", accessKey=k[0], secretKey=k[1], deletes=True)
copies = lambda: a.a.command("manageBucketCopies", "list", bucket="src")["copies"][0]
of = lambda s3, name: {o["Key"]: o["ETag"] for o in s3.list_objects_v2(Bucket=name).get("Contents", [])}
put = lambda key, body: a.s3.put_object(Bucket="src", Key=key, Body=body)
put("over", b"old")
until(lambda: copies()["waiting"] == 0, 30) and of(a.s3, "src") == of(b.s3, "dst") or setup("no copies")
time.sleep(5)   # (so that the next requests come over new connections, none of which has something before them)
holds[0] = True
put("over", b"first")
put("gone", b"first")
until(lambda: len(held) >= 2, 20) or setup("nothing was held back")
a.s.kill()
a.s.start() or setup("no start")
a.admin()
holds[0] = False
put("over", b"second")
a.s3.delete_object(Bucket="src", Key="gone")
time.sleep(4)
go.set()
until(lambda: copies()["waiting"] == 0, 75) or setup("the copies don't come to an end")
time.sleep(2)
ours, theirs = of(a.s3, "src"), of(b.s3, "dst")
check("gone" not in theirs, "a file that was deleted stays away")
check(ours["over"] == theirs.get("over"), "a file that was written anew is so there too")
done()
