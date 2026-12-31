"""Questions in SQL about one file (SelectObjectContent): CSV and JSON, packed or not, against the same reckoned in Python, broken questions
and files, limits, rights, and a reader who leaves. Run: python3 tests/files/select.py"""
import csv, gzip, io, json, random, time
import urllib3
from botocore.exceptions import ClientError, EventStreamError
from server import Server

CSV, JSON = {"FileHeaderInfo": "USE"}, {"Type": "LINES"}


def ask(s3, key, sql, i=None, o=None, bucket="box", **more):
    """Gives the records as text, the counts, and which events came."""
    i = i or {"CSV": CSV}
    r = s3.select_object_content(Bucket=bucket, Key=key, Expression=sql, ExpressionType="SQL", InputSerialization=i, OutputSerialization=o or {"CSV": {}}, **more)
    out, stats, kinds = b"", None, []
    for e in r["Payload"]:
        kinds += e
        if "Records" in e:
            out += e["Records"]["Payload"]
        if "Stats" in e:
            stats = e["Stats"]["Details"]
    assert kinds[-1] == "End" and kinds[-2] == "Stats", kinds
    return out.decode(), stats, kinds


def fails(f, code, status=400):
    try:
        f()
    except EventStreamError as e:
        assert e.response["Error"]["Code"] == code, e
        return "late"
    except ClientError as e:
        assert e.response["Error"]["Code"] == code, e
        assert status is None or e.response["ResponseMetadata"]["HTTPStatusCode"] == status, e
        return "early"
    raise AssertionError(f"it was not refused with {code}")


def small(s):
    s.s3.put_object(Bucket="box", Key="people.csv", Body='name,age,town\nAnn,31,"Oslo, N"\nBob,9,Rome\nCém,45,"say ""hi"""\n'.encode())
    s.s3.put_object(Bucket="box", Key="log.json", Body=b'{"id":1,"who":{"n":"a"},"t":[1,2]}\n{"id":2.50,"who":{"n":"b"},"x":null}\n')
    s.s3.put_object(Bucket="box", Key="doc.json", Body=b'{"rows":[{"v":1},{"v":5},{"v":7}],"more":true}')
    c = lambda sql, **m: ask(s.s3, "people.csv", sql, **m)[0]
    assert c("SELECT * FROM S3Object") == 'Ann,31,"Oslo, N"\nBob,9,Rome\nCém,45,"say ""hi"""\n'
    assert c("select s.name, s.age from s3object s where cast(s.age as int) > 30 limit 1") == "Ann,31\n"
    assert c("SELECT COUNT(*), AVG(CAST(age AS FLOAT)), MIN(name), MAX(town) FROM S3Object s").startswith("3,28.33333")
    assert c("SELECT s._2 FROM S3Object s", i={"CSV": {"FileHeaderInfo": "IGNORE"}}) == "31\n9\n45\n"
    assert c("SELECT s._1 FROM S3Object s", i={"CSV": {}}) == "name\nAnn\nBob\nCém\n"
    assert json.loads(c("SELECT town FROM S3Object WHERE name LIKE 'C%'", o={"JSON": {}})) == {"town": 'say "hi"'}
    assert c("SELECT name, town FROM S3Object LIMIT 1", o={"CSV": {"FieldDelimiter": "|", "QuoteFields": "ALWAYS", "RecordDelimiter": "\r\n"}}) == '"Ann"|"Oslo, N"\r\n'
    assert c("SELECT name FROM S3Object WHERE age = 'nobody'") == ""
    j = lambda sql, key="log.json", **i: ask(s.s3, key, sql, {"JSON": {**JSON, **i}}, {"JSON": {}})[0]
    assert j("SELECT s.id, s.who.n AS n FROM S3Object s") == '{"id":1,"n":"a"}\n{"id":2.50,"n":"b"}\n'
    assert j("SELECT s.t[1] AS second FROM S3Object s WHERE s.t IS NOT MISSING") == '{"second":2}\n'
    assert j("SELECT r.v FROM S3Object[*].rows[*] r WHERE r.v > 4", "doc.json", Type="DOCUMENT") == '{"v":5}\n{"v":7}\n'
    s.s3.put_object(Bucket="box", Key="empty", Body=b"")
    assert ask(s.s3, "empty", "SELECT COUNT(*) FROM S3Object")[0] == "0\n"
    print("small files answer as they should")


def refused(s):
    q = lambda sql="SELECT * FROM S3Object", key="people.csv", i=None, o=None, status=400, code=None, **m: fails(lambda: ask(s.s3, key, sql, i, o, **m), code, status)
    for sql in ["", "SELECT", "DELETE FROM S3Object", "SELECT * FROM S3Object; SELECT 1", "SELECT * FROM S3Object WHERE", "SELECT 'a FROM S3Object", "SELECT nofunc(1) FROM S3Object", "SELECT * FROM S3Object ORDER BY 1"]:
        try:
            ask(s.s3, "people.csv", sql)
            raise AssertionError(sql)
        except ClientError as e:
            assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 400, (sql, e)
    q(key="none", code="NoSuchKey", status=404)
    fails(lambda: ask(s.s3, "a", "SELECT * FROM S3Object", bucket="nobox"), "NoSuchBucket", 404)
    q(i={"Parquet": {}}, code="NotImplemented", status=501)
    q(i={"CSV": {}, "CompressionType": "BZIP2"}, code="NotImplemented", status=501)
    q(i={"CSV": {"FileHeaderInfo": "PERHAPS"}}, code="InvalidFileHeaderInfo")
    q(i={"JSON": {"Type": "LINES"}, "CSV": {}}, code="ObjectSerializationConflict")
    # content that is not what the question says
    s.s3.put_object(Bucket="box", Key="broken.json", Body=b'{"a":1}\n{"a":')
    fails(lambda: ask(s.s3, "broken.json", "SELECT * FROM S3Object", {"JSON": JSON}), "JSONParsingError", None)
    body = b"x" * (2 << 20) + b"\n"
    s.s3.put_object(Bucket="box", Key="wide", Body=body)
    fails(lambda: ask(s.s3, "wide", "SELECT * FROM S3Object", {"CSV": {}}), "OverMaxRecordSize", None)
    # one that is packed so that it is a thousand times as long
    s.s3.put_object(Bucket="box", Key="bomb", Body=gzip.compress(bytes(200 << 20), 9))
    fails(lambda: ask(s.s3, "bomb", "SELECT * FROM S3Object", {"CSV": {}, "CompressionType": "GZIP"}), "OverMaxRecordSize", None)
    # not whole
    whole = gzip.compress(b"a,b\n" * 1000)
    s.s3.put_object(Bucket="box", Key="cut", Body=whole[:-9])
    for key in ["cut", "people.csv"]:
        try:
            ask(s.s3, key, "SELECT COUNT(*) FROM S3Object", {"CSV": {}, "CompressionType": "GZIP"})
            raise AssertionError(key)
        except (ClientError, EventStreamError):
            pass
    print("what makes no sense is refused with a reason")


def big(s):
    rng = random.Random(4)
    rows = [{"id": i, "word": rng.choice(["a", "b,c", 'd"e', "f\ng", "ü"]), "n": rng.randrange(-500, 500), "f": rng.random()} for i in range(300_000)]
    t = io.StringIO()
    w = csv.DictWriter(t, ["id", "word", "n", "f"], lineterminator="\n")
    w.writeheader()
    w.writerows(rows)
    lines = "".join(json.dumps(r) + "\n" for r in rows).encode()
    files = {"big.csv": (t.getvalue().encode(), {"CSV": {**CSV, "AllowQuotedRecordDelimiter": True}}), "big.json": (lines, {"JSON": JSON}), "array.json": (json.dumps({"r": rows}).encode(), {"JSON": {"Type": "DOCUMENT"}})}
    for key, (b, how) in files.items():
        frm = "S3Object[*].r[*]" if key == "array.json" else "S3Object"
        for name, content, more in [(key, b, {}), (key + ".gz", gzip.compress(b, 1), {"CompressionType": "GZIP"})]:
            s.s3.put_object(Bucket="box", Key=name, Body=content)
            start = time.time()
            out, stats, _ = ask(s.s3, name, f"SELECT s.id, s.word FROM {frm} s WHERE CAST(s.n AS INT) BETWEEN 0 AND 99 AND s.word <> 'a'", {**how, **more}, {"JSON": {}})
            took = time.time() - start
            assert [json.loads(l) for l in out.split("\n")[:-1]] == [{"id": str(r["id"]) if "csv" in key else r["id"], "word": r["word"]} for r in rows if 0 <= r["n"] <= 99 and r["word"] != "a"]
            assert stats["BytesScanned"] == len(content) and stats["BytesProcessed"] == len(b) and stats["BytesReturned"] == len(out.encode()), stats
            total = ask(s.s3, name, f"SELECT SUM(CAST(s.n AS INT)), COUNT(*), MIN(CAST(s.n AS INT)) FROM {frm} s", {**how, **more})[0]
            assert total.strip() == f"{sum(r['n'] for r in rows)},{len(rows)},{min(r['n'] for r in rows)}", total
            print(f"  {name}: {len(b) / took / 1e6:.0f} MB a second")
    # each line is in exactly one range, wherever they are cut
    b = lines
    cuts = sorted({0, *(rng.randrange(len(b)) for _ in range(6)), len(b)})
    got = ""
    for a, z in zip(cuts, cuts[1:]):
        got += ask(s.s3, "big.json", "SELECT s.id FROM S3Object s", {"JSON": JSON}, ScanRange={"Start": a, "End": z})[0]
    assert got.split() == [str(r["id"]) for r in rows]
    assert "Progress" in ask(s.s3, "big.json", "SELECT COUNT(*) FROM S3Object", {"JSON": JSON}, RequestProgress={"Enabled": True})[2]
    print("large files give what Python reckons, whole, packed and in ranges")


def rights(s):
    s.s3.create_bucket(Bucket="other")
    s.s3.put_object(Bucket="other", Key="a", Body=b"1\n")
    writes = s.client(*s.new_key([{"bucket": "box", "level": "read"}]))
    assert ask(writes, "people.csv", "SELECT COUNT(*) FROM S3Object")[0] == "3\n"
    fails(lambda: ask(writes, "a", "SELECT * FROM S3Object", bucket="other"), "AccessDenied", 403)
    r = urllib3.PoolManager().request("POST", f"http://127.0.0.1:{s.s3_port}/box/people.csv?select&select-type=2", body=b"<SelectObjectContentRequest/>")
    assert r.status == 403, r.status
    # the right is that to read this very file
    s.s3.put_object(Bucket="box", Key="in/a", Body=b"n\n1\n2\n")
    folder = s.client(*s.new_key([{"bucket": "box", "folder": "in/", "level": "read"}]))
    assert ask(folder, "in/a", "SELECT COUNT(*) FROM S3Object")[0] == "2\n"
    fails(lambda: ask(folder, "people.csv", "SELECT * FROM S3Object"), "AccessDenied", 403)
    sends = s.client(*s.new_key([{"bucket": "box", "can": ["upload"]}]))
    fails(lambda: ask(sends, "in/a", "SELECT * FROM S3Object"), "AccessDenied", 403)
    # a version, and one that was deleted
    s.s3.put_bucket_versioning(Bucket="box", VersioningConfiguration={"Status": "Enabled"})
    s.s3.put_object(Bucket="box", Key="v", Body=b"new\n")
    s.s3.delete_object(Bucket="box", Key="v")
    fails(lambda: ask(s.s3, "v", "SELECT * FROM S3Object"), "NoSuchKey", 404)
    print("only a key that may read the file may ask")


def leaves(s):
    """Whoever goes away takes the question along: a heavy one ends, and others get its place."""
    key = "heavy.json"
    s.s3.put_object(Bucket="box", Key=key, Body=b'{"a":"' + b"ab" * 2000 + b'"}\n' * 1 + (b'{"a":"' + b"ab" * 2000 + b'"}\n') * 30_000)
    sql = "SELECT COUNT(*) FROM S3Object s WHERE " + " OR ".join(["s.a LIKE '%a%b%a%b%a%c%'"] * 100)
    gone = []
    for _ in range(3):
        r = s.s3.select_object_content(Bucket="box", Key=key, Expression=sql, ExpressionType="SQL", InputSerialization={"JSON": JSON}, OutputSerialization={"CSV": {}})
        gone.append(r)
    used = lambda: sum(float(x) for x in open(f"/proc/{s.process.pid}/stat").read().split()[13:15]) / 100
    a = used()
    time.sleep(1)
    busy = used() - a
    assert busy > 0.9, busy
    for r in gone:
        r["Payload"]._raw_stream.close()
    time.sleep(3)
    a = used()
    time.sleep(1)
    assert used() - a < 0.3, "the questions go on although nobody waits"
    print("a question ends when its reader leaves")


with Server() as s:
    s.s3.create_bucket(Bucket="box")
    small(s)
    refused(s)
    big(s)
    rights(s)
    leaves(s)
print("fine")
