"""Sessions of SFTP that keep files and folders open, or ask ahead, take no more of the server's memory than one key may have; and what they write is no larger than what they send."""
from s3_lab import *
try:
    import paramiko
    from paramiko.sftp import CMD_CLOSE, CMD_OPENDIR, CMD_READDIR
except ImportError:
    skip("needs: pip install paramiko")
import concurrent.futures, resource

f = Files(limits={resource.RLIMIT_DATA: 1 << 29})   # a small machine, where a key may have 16 MB for each kind
f.s3.create_bucket(Bucket="box")
f.s3.put_object(Bucket="box", Key="large", Body=os.urandom(4 << 20))
with concurrent.futures.ThreadPoolExecutor(8) as pool:
    list(pool.map(lambda i: f.s3.put_object(Bucket="box", Key=f"many/{i:04d}" + "n" * 1000, Body=b""), range(1000)))
reads = f.key({"bucket": "box", "level": "read"})
sends = f.key({"bucket": "box", "can": ["upload"]})
MOST, N, EACH = 90, 3, 60   # MB, sessions, handles in each


def grows(what, k, hold):
    base, keep, one = f.memory(), [], None
    for _ in range(N):
        try:
            c = f.sftp(k, one)
        except (OSError, EOFError, paramiko.SSHException):
            check(f.s.p.poll() is None, f"the server still runs after {len(keep)} {what}")
            done() if f.s.p.poll() is not None else None
            continue
        one = c.one
        for h in range(EACH):
            try:
                hold(c, len(keep), keep)
            except (OSError, paramiko.SSHException):
                pass   # refused, which is right
    more = f.memory() - base
    check(more < MOST, f"{N * EACH} {what} take {more} MB")
    alive = until(lambda: f.s3.get_object(Bucket="box", Key="large")["ContentLength"] == 4 << 20, 10)
    check(alive, "and others are served")
    one.close()
    time.sleep(1)


def file(c, n, keep):
    h = c.open("/box/large")
    h.read(1000)
    keep.append(h)


def folder(c, n, keep):
    h = c._request(CMD_OPENDIR, "/box/many")[1].get_binary()
    c._request(CMD_READDIR, h), c._request(CMD_READDIR, h)
    keep.append(h)


def upload(c, n, keep):
    h = c.open(f"/box/up{n}-{id(c)}", "wb")
    h.set_pipelined(True)
    for _ in range(31):
        h.write(b"x" * 32768)
    keep.append(h)


grows("files that are read from", reads, file)
grows("folders that are listed", reads, folder)
grows("files that are written in order", sends, upload)

# a little at a time, a file must not grow by what nobody has sent
c = f.sftp()
with c.open("/box/grown", "wb") as h:
    h.write(b"x")
for i in range(1, 5):
    if why(c.truncate, "/box/grown", i * (60 << 20)):
        break
size = c.stat("/box/grown").st_size >> 20
check(size <= 130, f"a file that one byte was sent for has {size} MB")

# 1024 bytes are a path like any other, and what came too late is said to
name = "k" * 1022
f.s3.put_object(Bucket="box", Key="p/" + name, Body=b"1")
check(why(c.stat, "/box/p/" + name) is None and why(c.remove, "/box/p/" + name) is None, "a path of 1024 bytes can be used")
h = c.open("/box/log", "wb")
h.write(b"one")
c.rename("/box/log", "/box/log.1")
h.set_pipelined(True)
late = why(h.write, b"two") or why(c._request, CMD_CLOSE, h.handle)   # (what paramiko's own close() hears, it keeps for itself)
check(late or f.s3.get_object(Bucket="box", Key="log.1")["Body"].read() == b"onetwo", f"what is written after the file got another name is not lost in silence: {late}")
done()
