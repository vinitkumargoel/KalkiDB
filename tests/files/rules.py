"""Whether old files go by the rules of their buckets, and nothing else does. Run: python3 tests/files/rules.py [--many 1000000]
Needs a debug build: with KALKIDB_FILES_HURRY a day of a rule lasts two seconds, and an hour between two runs does too.
--many: how long a run takes with so many files, and what others notice of it."""
import concurrent.futures, datetime, os, random, re, subprocess, sys, tempfile, threading, time
import pymongo
from bson import ObjectId
from lab import code_of, keys_of, refused, until
from server import Server, free_port

HURRY = {"KALKIDB_FILES_HURRY": "1"}
NOW = lambda: datetime.datetime.now(datetime.timezone.utc)
AGO = lambda seconds: NOW() - datetime.timedelta(seconds=seconds)
OLD = {"Days": 1000}                 # 2,000 seconds here
LONG_AGO, NOT_SO_LONG = 5000, 1000   # seconds: such files are too old for that, or not


def rule(id="r", filter=None, on=True, **what):
    return {"ID": id, "Filter": filter if filter is not None else {"Prefix": ""}, "Status": "Enabled" if on else "Disabled", **(what or {"Expiration": OLD})}


def give(s, bucket, *rules):
    s.s3.put_bucket_lifecycle_configuration(Bucket=bucket, LifecycleConfiguration={"Rules": list(rules)})


def said(s):
    with open(os.path.join(s.dir, "out.log"), errors="replace") as f:
        return f.read()


def bucket(s, name, **files):
    """A new one with files of these ages in seconds."""
    s.s3.create_bucket(Bucket=name)
    for key, age in files.items():
        s.s3.put_object(Bucket=name, Key=key, Body=key.encode())
        older(s, name, key, age)
    return name


def older(s, name, key, age):
    r = s.inside.kalkidb_files.objects.update_one({"b": name, "k": key}, {"$set": {"at": AGO(age)}})
    assert r.modified_count == 1, key


def forms(s):
    s3, b = s.s3, bucket(s, "forms")
    refused(lambda: s3.get_bucket_lifecycle_configuration(Bucket=b), "NoSuchLifecycleConfiguration")
    day = datetime.datetime(2030, 1, 2, tzinfo=datetime.timezone.utc)
    tag = lambda k, v="": {"Key": k, "Value": v}
    all = [
        rule("all"),
        rule("logs & <more>", {"Prefix": "logs/ü"}, Expiration={"Date": day}),
        rule("tag", {"Tag": tag("a", "1")}, on=False),
        rule("and", {"And": {"Prefix": "x", "Tags": [tag("a"), tag("b", "ü&")], "ObjectSizeGreaterThan": 5, "ObjectSizeLessThan": 10**12}}),
        rule("large", {"ObjectSizeGreaterThan": 10**9}, NoncurrentVersionExpiration={"NoncurrentDays": 3, "NewerNoncurrentVersions": 7}),
        rule("rest", Expiration={"ExpiredObjectDeleteMarker": True}, AbortIncompleteMultipartUpload={"DaysAfterInitiation": 9}),
    ]
    give(s, b, *all)
    assert s3.get_bucket_lifecycle_configuration(Bucket=b)["Rules"] == all
    # the form of the first years, and a rule without a name
    s3.put_bucket_lifecycle_configuration(Bucket=b, LifecycleConfiguration={"Rules": [{"Prefix": "old/", "Status": "Enabled", "Expiration": {"Days": 9}}]})
    [r] = s3.get_bucket_lifecycle_configuration(Bucket=b)["Rules"]
    assert r["Filter"] == {"Prefix": "old/"} and r["ID"] and r["Expiration"] == {"Days": 9}, r
    kept = s3.get_bucket_lifecycle_configuration(Bucket=b)["Rules"]
    refused(lambda: give(s, b, rule(Transitions=[{"Days": 1, "StorageClass": "GLACIER"}])), "NotImplemented")
    for bad in [
        [rule(), rule()],
        [rule(Expiration={"Days": 0})],
        [rule(Expiration={"Date": day + datetime.timedelta(hours=1)})],
        [rule(Expiration={"Days": 1, "Date": day})],
        [rule(NoncurrentVersionExpiration={"NewerNoncurrentVersions": 7})],
        [rule(filter={"Tag": tag("a")}, AbortIncompleteMultipartUpload={"DaysAfterInitiation": 9})],
        [rule(filter={"ObjectSizeLessThan": 9}, Expiration={"ExpiredObjectDeleteMarker": True})],
        [rule(filter={"And": {"Tags": [tag("a", "1"), tag("a", "2")]}})],
        [rule(str(i)) for i in range(1001)],
    ]:
        refused(lambda: give(s, b, *bad), "InvalidRequest", "InvalidArgument", "MalformedXML")
    assert s3.get_bucket_lifecycle_configuration(Bucket=b)["Rules"] == kept
    refused(lambda: give(s, "nobody", rule()), "NoSuchBucket")
    reader = s.client(*s.new_key([{"bucket": b, "level": "write"}]))
    refused(lambda: reader.put_bucket_lifecycle_configuration(Bucket=b, LifecycleConfiguration={"Rules": [rule()]}), "AccessDenied")
    s3.delete_bucket_lifecycle(Bucket=b)
    refused(lambda: s3.get_bucket_lifecycle_configuration(Bucket=b), "NoSuchLifecycleConfiguration")


def headers(s):
    s3, b = s.s3, bucket(s, "heads")
    assert "Expiration" not in s3.put_object(Bucket=b, Key="a/1", Body=b"x")
    give(s, b, rule("späte"), rule("soon", {"Prefix": "a/"}, Expiration={"Date": datetime.datetime(2039, 1, 2, tzinfo=datetime.timezone.utc)}), rule("off", on=False, Expiration={"Days": 1}))
    put = s3.put_object(Bucket=b, Key="a/1", Body=b"x")
    assert "rule-id=\"sp%C3%A4te\"" in put["Expiration"], put
    copied = s3.copy_object(Bucket=b, Key="b", CopySource=f"{b}/a/1")
    assert copied["Expiration"] and s3.head_object(Bucket=b, Key="b")["Expiration"] == copied["Expiration"]
    assert s3.get_object(Bucket=b, Key="a/1", Range="bytes=0-0")["Expiration"] == put["Expiration"] == s3.get_object(Bucket=b, Key="a/1")["Expiration"]
    give(s, b, rule("day", {"Prefix": "a/"}, Expiration={"Date": datetime.datetime(2039, 1, 2, tzinfo=datetime.timezone.utc)}))
    assert s3.head_object(Bucket=b, Key="a/1")["Expiration"] == 'expiry-date="Sun, 02 Jan 2039 00:00:00 GMT", rule-id="day"'
    assert "Expiration" not in s3.head_object(Bucket=b, Key="b")


def files(s):
    """Which files go: by prefix, size, tags, all at once, by date, and which don't."""
    s3 = s.s3
    b = bucket(s, "ages", **{"logs/old": LONG_AGO, "logs/young": NOT_SO_LONG, "log": LONG_AGO, "logs/later": -LONG_AGO, "other": LONG_AGO})
    # stored while the clock was wrong: nobody knows how old it is
    s3.put_object(Bucket=b, Key="logs/1970", Body=b"")
    s.inside.kalkidb_files.objects.update_one({"b": b, "k": "logs/1970"}, {"$set": {"at": datetime.datetime(1970, 1, 2)}})
    give(s, b, rule("logs", {"Prefix": "logs/"}), rule("off", {"Prefix": "other"}, on=False))
    c = bucket(s, "sizes", **{k: LONG_AGO for k in ["1", "333", "55555", "tagged", "half", "new"]})
    tags = lambda k, *t: s.inside.kalkidb_files.objects.update_one({"b": c, "k": k}, {"$set": {"g": [list(x) for x in t]}})
    tags("tagged", ("a", "1"), ("b", "2")), tags("half", ("a", "1")), tags("new", ("b", "2"), ("a", "1"))
    older(s, c, "new", NOT_SO_LONG)
    pair = [{"Key": "a", "Value": "1"}, {"Key": "b", "Value": "2"}]
    give(s, c, rule("size", {"And": {"ObjectSizeGreaterThan": 1, "ObjectSizeLessThan": 5, "Prefix": "3"}}), rule("tags", {"And": {"Tags": pair}}))
    d = bucket(s, "dates", a=0, b=LONG_AGO)
    give(s, d, rule(filter={"Prefix": "a"}, Expiration={"Date": datetime.datetime(2025, 1, 1, tzinfo=datetime.timezone.utc)}), rule("later", Expiration={"Date": datetime.datetime(2100, 1, 1, tzinfo=datetime.timezone.utc)}))
    left = lambda: [keys_of(s3, x) for x in (b, c, d)]
    good = [["log", "logs/1970", "logs/later", "logs/young", "other"], ["1", "55555", "half", "new"], ["b"]]
    until(lambda: left() == good, 20, "the old files are gone, and only they")
    time.sleep(5)
    assert left() == good, left()
    log = said(s)
    for line in ['the rule "logs" of the bucket ages has deleted 1 file\n', 'the rule "size" of the bucket sizes has deleted 1 file\n', 'the rule "tags" of the bucket sizes has deleted 1 file\n']:
        assert line.strip() in log, line


def many_prefixes(s):
    """More files than are read at a time, with rules that overlap."""
    b = bucket(s, "pages")
    base = {"b": b, "n": 0, "e": "d41d8cd98f00b204e9800998ecf8427e", "t": "a/b", "c": []}
    cards = [{**base, "k": f"{p}/{i:05}", "at": AGO(LONG_AGO if i % 2 else 0)} for p in "abc" for i in range(2500)]
    s.inside.kalkidb_files.objects.insert_many(cards)
    give(s, b, rule("1", {"Prefix": "a/"}), rule("2", {"Prefix": "a/0"}), rule("3", {"Prefix": "c/01"}))
    want = sorted(c["k"] for c in cards if int(c["k"][2:]) % 2 == 0 or c["k"][0] == "b" or c["k"][0] == "c" and c["k"][2:4] != "01")
    until(lambda: len(keys_of(s.s3, b)) <= len(want), 60, "all pages are done")
    time.sleep(3)
    assert keys_of(s.s3, b) == want


def changed_meanwhile(s):
    """Rules that are taken away while they are carried out stop at once."""
    b = bucket(s, "halt")
    n = 20_000
    s.inside.kalkidb_files.objects.insert_many([{"b": b, "k": f"{i:05}", "n": 0, "e": "", "t": "a/b", "c": [], "at": AGO(LONG_AGO)} for i in range(n)])
    count = lambda: s.db.kalkidb_files.objects.count_documents({"b": b})
    give(s, b, rule())
    until(lambda: count() < n - 200, 30, "it has begun")
    s.s3.delete_bucket_lifecycle(Bucket=b)
    left = count()
    time.sleep(5)
    assert left - 1 <= count() <= left and left > 100, (left, count())
    s.inside.kalkidb_files.objects.delete_many({"b": b})


def not_understood(s):
    """A rule that this server can't read stops all of its bucket, and no other bucket."""
    b, c = bucket(s, "broken", a=LONG_AGO), bucket(s, "sound", a=LONG_AGO)
    set = lambda rules: s.inside.kalkidb_files.buckets.update_one({"_id": b}, {"$set": {"rules": rules}})
    good = {"id": "g", "on": True, "days": 1000}
    for bad in [{"id": "x", "on": True, "days": 1000, "suffix": ".log"}, {"id": "x", "on": True, "days": "1000"}, {"id": "x", "days": 1000}, 7]:
        set([good, bad])
        time.sleep(3)
        assert keys_of(s.s3, b) == ["a"], bad
        assert "Expiration" not in s.s3.head_object(Bucket=b, Key="a")
    give(s, c, rule())
    until(lambda: not keys_of(s.s3, c), 20, "the other bucket is done")
    assert keys_of(s.s3, b) == ["a"] and 1 <= said(s).count("the rules for old files of the bucket broken can't be read") <= 4
    set([good])
    until(lambda: not keys_of(s.s3, b), 20, "it is done when all is well again")


def uploads(s):
    """Unfinished uploads go by the rule, and stay by it when the usual time would end them."""
    s3, b = s.s3, bucket(s, "parts")
    ids = {}
    for key, age in {"a/old": LONG_AGO, "a/young": NOT_SO_LONG, "b/old": LONG_AGO, "c/old": 9 * 86400}.items():
        ids[key] = s3.create_multipart_upload(Bucket=b, Key=key)["UploadId"]
        s3.upload_part(Bucket=b, Key=key, UploadId=ids[key], PartNumber=1, Body=b"x" * 1000)
        s.inside.kalkidb_files.uploads.update_one({"_id": ObjectId(ids[key])}, {"$set": {"at": AGO(age)}})
        if key == "a/old":
            give(s, b, rule(filter={"Prefix": "a/"}, AbortIncompleteMultipartUpload={"DaysAfterInitiation": 1000}), rule("long", {"Prefix": "c/"}, AbortIncompleteMultipartUpload={"DaysAfterInitiation": 10**6}))
    left = lambda: [u["Key"] for u in s3.list_multipart_uploads(Bucket=b).get("Uploads", [])]
    until(lambda: left() == ["a/young", "b/old", "c/old"], 20, "the old upload is gone")
    time.sleep(5)
    assert left() == ["a/young", "b/old", "c/old"], left()
    assert s.db.kalkidb_files.parts.count_documents({}) == 3
    assert "of the bucket parts has deleted 1 unfinished upload" in said(s)
    # without a rule the usual seven days hold
    s3.delete_bucket_lifecycle(Bucket=b)
    until(lambda: left() == ["a/young", "b/old"], 20, "the usual time holds again")


def busy_writers(s, seconds=20):
    """Files that are replaced all the time, some as the rules come for the old ones: none goes before its time."""
    b = bucket(s, "busy")
    give(s, b, rule(Expiration={"Days": 1}))
    wrong, puts, gone = [], [0], [0]
    end = time.time() + seconds

    def write(n):
        s3, rnd, stored = s.client(), random.Random(n), {}
        while time.time() < end and not wrong:
            key = f"{n}-{rnd.randrange(4)}"
            t = time.time()
            if rnd.random() < .5:
                r = code_of(lambda: s3.get_object(Bucket=b, Key=key)["Body"].read())
                gone[0] += r == "NoSuchKey"
                # (a day and what is left of the one before: 2 to 4 seconds)
                if r and key in stored and time.time() - stored[key] < 1.9:
                    wrong.append((key, r, time.time() - stored[key]))
            else:
                s3.put_object(Bucket=b, Key=key, Body=os.urandom(3000))
                stored[key], puts[0] = t, puts[0] + 1
            time.sleep(rnd.choice([0, .01, .5, 1.5]))

    threads = [threading.Thread(target=write, args=(n,)) for n in range(8)]
    [t.start() for t in threads], [t.join() for t in threads]
    assert not wrong, wrong
    assert puts[0] > 50 and gone[0] > 5, (puts, gone)
    until(lambda: not keys_of(s.s3, b), 20, "all are gone in the end")


SHIM = """
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
int clock_gettime(clockid_t id, struct timespec *t) {
    static int (*real)(clockid_t, struct timespec *);
    if (!real) real = dlsym(RTLD_NEXT, "clock_gettime");
    int r = real(id, t);
    long by = 0;
    FILE *f = id == CLOCK_REALTIME ? fopen(getenv("CLOCK_FILE"), "r") : 0;
    if (f) { if (fscanf(f, "%ld", &by) != 1) by = 0; fclose(f); }
    t->tv_sec += by;
    return r;
}
"""


def clock():
    """A clock that is set while the server runs. Left out without a C compiler."""
    d = tempfile.mkdtemp(prefix="kalkidb-files-")
    lib, at = os.path.join(d, "clock.so"), os.path.join(d, "clock")
    with open(lib + ".c", "w") as f:
        f.write(SHIM)
    try:
        subprocess.run(["cc", "-shared", "-fPIC", "-o", lib, lib + ".c", "-ldl"], check=True, capture_output=True)
    except (OSError, subprocess.CalledProcessError):
        return "no clock was set (no C compiler)"

    def set(seconds):
        with open(at + ".new", "w") as f:
            f.write(str(seconds))
        os.rename(at + ".new", at)

    set(0)
    with Server(inside=True, env={**HURRY, "LD_PRELOAD": lib, "CLOCK_FILE": at}) as s:
        b = bucket(s, "clock", a=0, b=0)
        old = bucket(s, "clock-old", a=LONG_AGO)
        give(s, b, rule())
        give(s, old, rule())
        until(lambda: not keys_of(s.s3, old), 20, "rules hold")
        count = lambda: s.db.kalkidb_files.objects.count_documents({"b": b})
        # (now both files seem to be old)
        set(3600)
        time.sleep(9)
        assert count() == 2, "a clock that has just been set is believed"
        until(lambda: count() == 0, 30, "it is believed after a while")
        s.inside.kalkidb_files.objects.insert_one({"b": b, "k": "c", "n": 0, "e": "", "t": "a/b", "c": [], "at": AGO(-3600)})
        set(3600 + 40 * 86400)
        time.sleep(30)
        assert count() == 1 and "the clock has gone on by 40 days at once" in said(s)
    return "and with a clock that was set"


def versions(s):
    """Old versions and marks of deleted files."""
    b, f = bucket(s, "versions"), s.inside.kalkidb_files
    if "versions" not in f.list_collection_names():
        f.versions.create_index([("b", 1), ("k", 1), ("v", 1)], unique=True, name="place")
        f.versions.create_index([("b", 1), ("k", 1), ("o", -1)], name="newest")
    f.buckets.update_one({"_id": b}, {"$set": {"versions": "on"}})

    def card(k, o, age, **more):
        v = f"{o:010x}{random.getrandbits(88):022x}" if o else ""
        return {"b": b, "k": k, "n": 0, "e": "", "t": "a/b", "c": [], "v": v, "o": o, "at": AGO(age), **more}

    red = {"g": [["a", "1"], ["b", "2"]]}
    f.objects.insert_many([card("a", 5, NOT_SO_LONG), card("many", 5000, LONG_AGO), card("tags", 3, LONG_AGO)])
    f.versions.insert_many([
        card("a", 4, 9000), card("a", 3, 9100), card("a", 0, 9200),
        card("dead", 3, LONG_AGO, gone=True), card("dead", 2, 9000), card("dead", 1, 9100),
        card("lonely", 1, LONG_AGO, gone=True), card("young", 1, NOT_SO_LONG, gone=True),
        card("tags", 2, 9000, **red), card("tags", 1, 9100),
        *(card("many", i, 12000 - i) for i in range(1, 2501)),
    ])
    left = lambda: {k: sorted(d["o"] for d in f.versions.find({"b": b, "k": k})) for k in f.versions.distinct("k", {"b": b})}
    start = left()
    give(s, b, rule(filter={"Tag": {"Key": "a", "Value": "1"}}, NoncurrentVersionExpiration={"NoncurrentDays": 1000}))
    until(lambda: left() == {**start, "tags": [1]}, 30, "the version with a tag is gone")
    give(s, b, rule(NoncurrentVersionExpiration={"NoncurrentDays": 1000, "NewerNoncurrentVersions": 2}))
    # (4 is old since 5 came, which is not long ago, and one of the two that are kept)
    want = {"a": [3, 4], "dead": [1, 2, 3], "lonely": [1], "young": [1], "many": [2499, 2500], "tags": [1]}
    until(lambda: left() == want, 60, "old versions are gone")
    give(s, b, rule(NoncurrentVersionExpiration={"NoncurrentDays": 1000}, Expiration={"ExpiredObjectDeleteMarker": True}))
    until(lambda: left() == {"a": [4]}, 30, "all old ones, and then the marks that are left over")
    time.sleep(3)
    assert left() == {"a": [4]} and f.objects.count_documents({"b": b}) == 3
    # as the server itself makes them: replaced, deleted by the rule, and in the end nothing is left
    give(s, b, rule(filter={"Prefix": "live"}, Expiration={"Days": 2}, NoncurrentVersionExpiration={"NoncurrentDays": 2}))
    for i in range(3):
        s.s3.put_object(Bucket=b, Key="live", Body=b"")
    assert len(left()["live"]) == 2
    until(lambda: not f.objects.count_documents({"b": b, "k": "live"}), 20, "the file has gone")
    assert f.versions.find_one({"b": b, "k": "live"}, sort=[("o", -1)])["gone"], "it leaves a mark"
    until(lambda: "live" not in left(), 20, "the old versions have gone, and the mark after them")
    assert "old versions" in said(s)


class Member(Server):
    def start(self):
        try:
            super().start()
        except pymongo.errors.NotPrimaryError:
            pass


def members():
    """In a set only the primary does it, and a new one goes on."""
    d = tempfile.mkdtemp(prefix="kalkidb-files-")
    key = os.path.join(d, "key")
    with open(os.open(key, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write("onlyForTheseTests" * 3)
    all = [Member("--replSet", "rs", "--keyFile", key, env=HURRY) for _ in range(3)]
    try:
        bare = lambda m: pymongo.MongoClient("127.0.0.1", m.port, directConnection=True)
        bare(all[0]).admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{m.port}"} for i, m in enumerate(all)]})

        def primary():
            for m in all:
                try:
                    if m.process.poll() is None and bare(m).admin.command("hello")["isWritablePrimary"]:
                        return m
                except pymongo.errors.PyMongoError:
                    pass

        first = until(primary, 40, "a primary")
        bare(first).admin.command("createUser", "root", pwd="root", roles=["root"])
        made = until(lambda: first.new_key(), 20, "a key")
        for m in all:
            m.made = made
        s3 = first.s3
        until(lambda: code_of(lambda: s3.create_bucket(Bucket="set")) in (None, "BucketAlreadyOwnedByYou"), 30, "a bucket")
        for i in range(30):
            s3.put_object(Bucket="set", Key=f"{i:02}", Body=b"x" * 5000)
        give(first, "set", rule(Expiration={"Days": 4}))
        until(lambda: len(keys_of(s3, "set")) < 30, 40, "the first file has gone")
        first.stop(kill=True)
        second = until(primary, 40, "another primary")
        until(lambda: code_of(lambda: second.s3.put_object(Bucket="set", Key="new", Body=b"x")) is None, 30, "it takes files")
        until(lambda: not keys_of(second.s3, "set"), 60, "all have gone")
        [third] = [m for m in all if m not in (first, second)]
        assert "has deleted" in said(second) and "has deleted" not in said(third)
        until(lambda: not keys_of(third.s3, "set"), 20, "on the others too")
    finally:
        [m.process.kill() for m in all]


def measure(n):
    """A run with many files, beside one that reads and writes."""
    with Server(inside=True, env=HURRY) as s:
        b, c = bucket(s, "large"), bucket(s, "beside")
        # (without a file they would have no indexes)
        for at in range(0, n, 10_000):
            s.inside.kalkidb_files.objects.insert_many([{"b": b, "k": f"{i:08}", "n": 0, "e": "d41d8cd98f00b204e9800998ecf8427e", "t": "a/b", "c": [], "at": AGO(LONG_AGO if i % 100 == 0 else 0)} for i in range(at, min(at + 10_000, n))], ordered=False)

        def beside(seconds):
            took, end = [], time.time() + seconds
            while time.time() < end:
                t = time.perf_counter()
                s.s3.put_object(Bucket=c, Key="a", Body=b"x" * 1000)
                s.s3.get_object(Bucket=c, Key="a")["Body"].read()
                took.append(time.perf_counter() - t)
            took.sort()
            return f"{1000 * took[len(took) // 2]:.1f} ms, of 100 the slowest {1000 * took[len(took) * 99 // 100]:.1f} ms"

        quiet = beside(5)
        old = s.db.kalkidb_files.objects.count_documents({"b": b, "at": {"$lt": AGO(3000)}})
        start = time.time()
        give(s, b, rule(Expiration={"Days": 10_000 if "--none" in sys.argv else 1500}))
        with_run = beside(5)
        until(lambda: "of the bucket large has deleted" in said(s), 3600, "the run ends")
        print(f"{n} files, {old} of them old: a run took {time.time() - start:.0f} s. A put and a get beside it: {with_run}; without: {quiet}")


def alone(*all):
    """Runs these on a server of their own."""
    with Server(inside=True, env=HURRY) as s:
        for f in all:
            t = time.time()
            f(s)
            print(f"{f.__name__}: {time.time() - t:.0f} s", flush=True)


def main():
    if "--many" in sys.argv:
        return measure(int(sys.argv[sys.argv.index("--many") + 1]))
    # (they mostly wait)
    parts = [(alone, forms, headers, files, uploads), (alone, many_prefixes, changed_meanwhile), (alone, not_understood, versions), (alone, busy_writers), (members,), (clock,)]
    with concurrent.futures.ThreadPoolExecutor() as pool:
        *_, last = [f.result() for f in [pool.submit(*p) for p in parts]]
    print(f"rules hold, files that are replaced meanwhile live their time, a new primary goes on, {last}")


if __name__ == "__main__":
    main()
