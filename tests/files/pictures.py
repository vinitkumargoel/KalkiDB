"""JPG and PDF files from every side, with --compress: whole, in parts, from the middle, copied, replaced, deleted, by a link, after a kill,
after a start with and without the option, and in a backup's place. PDF files of one kind have to share what they have in common.
Run: python3 tests/files/pictures.py [folder with files of your own]"""
import hashlib, io, os, random, sys, time, urllib.request, zlib
from lab import until
from server import Server

r = random.Random(int(os.environ.get("SEED", 7)))
md5 = lambda b: hashlib.md5(b).hexdigest()


def jpg(size, tail=b""):
    """What a camera writes, as far as a store can tell: the segments of a JPEG, and data without order that never has a bare FF."""
    head = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x02\x00\x00\x48\x00\x48\x00\x00" + b"\xff\xe1" + (3002).to_bytes(2, "big") + b"Exif\0\0" + bytes(2994)
    return head + b"\xff\xda\x00\x0c\x03\x01\x00\x02\x11\x03\x11\x00\x3f\x00" + r.randbytes(size).replace(b"\xff", b"\xff\x00")[:size] + b"\xff\xd9" + tail


def pdf(fonts, lines, pictures=()):
    """A PDF with fonts, pages of text and pictures, each a stream of its own, packed as programs do."""
    o, at = io.BytesIO(b""), []
    o.write(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")

    def add(head, body):
        at.append(o.tell())
        o.write(b"%d 0 obj\n<<%s/Length %d>>\nstream\n" % (len(at), head, len(body)) + body + b"\nendstream\nendobj\n")

    for f in fonts:
        add(b"/Filter/FlateDecode/Length1 %d" % len(f), zlib.compress(f))
    for p in pictures:
        add(b"/Type/XObject/Subtype/Image/Filter/DCTDecode", p)
    add(b"/Filter/FlateDecode", zlib.compress("\n".join(f"BT ({x}) Tj ET" for x in lines).encode()))
    end = o.tell()
    o.write(b"xref\n0 %d\n0000000000 65535 f \n" % (len(at) + 1) + b"".join(b"%010d 00000 n \n" % a for a in at) + b"trailer\n<</Size %d>>\nstartxref\n%d\n%%%%EOF\n" % (len(at) + 1, end))
    return o.getvalue()


def words(n):
    return [f"{r.randrange(10**6)} x item {r.randrange(50)} at {r.random() * 100:.2f}" for _ in range(n)]


FONT, LOGO = [r.randbytes(30_000), r.randbytes(12_000)], jpg(9_000)
FILES = {
    **{f"photo/{n}.jpg": jpg(n) for n in (0, 1, 500, 65_000, 65_536, 1 << 20, (1 << 20) + 1, 3_400_000)},
    "photo/with a film behind it.jpg": jpg(200_000, b"\0\0\0\x18ftypmp42" + bytes(300_000)),
    "photo/cut short.jpg": jpg(90_000)[:50_000],
    "photo/only a name.jpg": b"this is no picture\n" * 4000,
    "scan/one page.pdf": pdf([], [], [jpg(800_000)]),
    "scan/many pages.pdf": pdf(FONT, words(20), [jpg(r.randrange(200_000, 700_000)) for _ in range(9)]),
    "text/long.pdf": pdf(FONT, words(60_000)),
    "text/not packed.pdf": b"%PDF-1.4\n" + "\n".join(words(40_000)).encode(),
    "text/empty.pdf": b"",
    "text/broken.pdf": pdf(FONT, words(500))[:-30_000],
    **{f"bill/{i}.pdf": pdf(FONT, words(r.randrange(5, 40)), [LOGO]) for i in range(150)},
}
for folder in sys.argv[1:]:
    for at, _, names in os.walk(folder):
        for n in names:
            if n.lower().endswith((".jpg", ".jpeg", ".pdf")) and os.path.getsize(os.path.join(at, n)) < 64 << 20:
                with open(os.path.join(at, n), "rb") as f:
                    FILES["own/" + os.path.relpath(os.path.join(at, n), folder)] = f.read()


def check(s, files, how):
    """Every byte, the checksum in the ETag, and places all over the file."""
    for k, b in files.items():
        got = s.s3.get_object(Bucket="box", Key=k)
        assert got["Body"].read() == b, (how, k)
        assert "-" in got["ETag"] or got["ETag"].strip('"') == md5(b), (how, k)
        assert s.s3.head_object(Bucket="box", Key=k)["ContentLength"] == len(b)
        for _ in range(4 if b else 0):
            a = r.randrange(len(b))
            z = min(len(b), a + r.choice([1, 100, 70_000, 1_500_000]))
            assert s.s3.get_object(Bucket="box", Key=k, Range=f"bytes={a}-{z - 1}")["Body"].read() == b[a:z], (how, k, a, z)
    assert s.db.admin.command("filesStatus")["damaged"] == 0


def used(s):
    return s.db.admin.command("filesStatus")["volumeBytes"]


if __name__ == "__main__":
    with Server("--compress") as s:
        s.s3.create_bucket(Bucket="box")
        for k, b in FILES.items():
            s.s3.put_object(Bucket="box", Key=k, Body=b, ContentType="image/jpeg" if "jp" in k[-4:] else "application/pdf")
        check(s, FILES, "at once")
        first, bills = used(s), sum(len(b) for k, b in FILES.items() if k.startswith("bill/"))
        # what the bills have in common goes once they are left alone
        until(lambda: used(s) < first - bills * .7, 90, f"{first} bytes, of which {bills} for bills, have become {used(s)}")
        small = used(s)
        check(s, FILES, "after they were written anew")

        # in parts, copied, replaced, by a link, under conditions
        big = FILES["scan/many pages.pdf"] + FILES["photo/3400000.jpg"] + FILES["text/long.pdf"]
        cut = [big[i:i + (5 << 20)] for i in range(0, len(big), 5 << 20)]
        up = s.s3.create_multipart_upload(Bucket="box", Key="parts.pdf")["UploadId"]
        done = [{"PartNumber": i + 1, "ETag": s.s3.upload_part(Bucket="box", Key="parts.pdf", UploadId=up, PartNumber=i + 1, Body=c)["ETag"]} for i, c in enumerate(cut)]
        s.s3.complete_multipart_upload(Bucket="box", Key="parts.pdf", UploadId=up, MultipartUpload={"Parts": done})
        s.s3.copy_object(Bucket="box", Key="copy of a bill.pdf", CopySource="box/bill/3.pdf")
        s.s3.put_object(Bucket="box", Key="bill/5.pdf", Body=FILES["photo/65536.jpg"])
        now = {**FILES, "parts.pdf": big, "copy of a bill.pdf": FILES["bill/3.pdf"], "bill/5.pdf": FILES["photo/65536.jpg"]}
        for k in ("photo/3400000.jpg", "bill/7.pdf"):
            with urllib.request.urlopen(s.s3.generate_presigned_url("get_object", Params={"Bucket": "box", "Key": k})) as got:
                assert got.read() == FILES[k]
        for k in [k for k in now if k.startswith("bill/") and int(k[5:-4]) % 3 == 0]:
            s.s3.delete_object(Bucket="box", Key=k)
            del now[k]
        check(s, now, "after changes")

        s.stop(kill=True)
        s.start()
        check(s, now, "after a kill")
        s.stop()
        s.options = ()
        s.start()
        check(s, now, "without the option")
        s.s3.put_object(Bucket="box", Key="later.pdf", Body=FILES["bill/8.pdf"])
        now["later.pdf"] = FILES["bill/8.pdf"]
        s.stop()
        s.options = ("--compress",)
        s.start()
        check(s, now, "with it again")
        for k in now:
            s.s3.delete_object(Bucket="box", Key=k)
        until(lambda: used(s) < 3 << 20, 60, "the space of deleted files comes back")
        print(f"ok: {len(FILES)} files, {sum(map(len, FILES.values())) / 1e6:.1f} MB took {first / 1e6:.1f} MB at first and {small / 1e6:.1f} later")
