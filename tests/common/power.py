"""What is left of a server's data directory when the power goes: powercut.c keeps, in a second directory, only what was flushed, and this
adds what the kernel had written of its own accord. Linux only."""
import os, shutil


def shadowed(data, shadow):
    """Makes the shadow of a data directory before a start, and gives the variables for powercut.c."""
    shutil.rmtree(shadow, ignore_errors=True)
    if os.path.exists(data):
        shutil.copytree(data, shadow)
    else:
        os.mkdir(shadow)
    return {"SHADOW": shadow, "SHADOWED": data}


def read(path):
    with open(path, "rb") as f:
        return f.read()


def some_pages(live, old, chance):
    """`old`, with some of the pages that differ as they are in `live`."""
    out = bytearray(len(live))
    for q in range(0, len(live), 4096):
        new, was = live[q:q + 4096], old[q:q + 4096]
        out[q:q + 4096] = new if chance() or was == new else was.ljust(len(new), b"\0")
    return out


def cut(data, shadow, R):
    """The server is dead: puts in the place of its directory what the disk has. Some pages the kernel had written on its own accord made it
    there as well, in any order."""
    segments(data, shadow, R)
    volumes(f"{data}/files", f"{shadow}/files", R)
    for f in os.listdir(data):
        if f.startswith("drive"):   # the drives of tests with KALKIDB_DRIVES
            volumes(f"{data}/{f}", f"{shadow}/{f}", R)
    for f in os.listdir(data):
        if not f.endswith(".idx") or R.random() < .3:
            continue  # it stays as it was at the start, or away
        b = bytearray(read(f"{data}/{f}"))
        if R.random() < .4:
            for q in range(0, len(b), 4096):
                if R.random() < .2:
                    b[q:q + 4096] = bytes(len(b[q:q + 4096]))
        with open(f"{shadow}/{f}", "wb") as o:
            o.write(b)
    shutil.rmtree(data)
    os.rename(shadow, data)


def segments(data, shadow, R):
    for f in os.listdir(data):
        if not f.endswith(".seg"):
            continue
        a, b = f"{data}/{f}", f"{shadow}/{f}"
        if not os.path.exists(b) and R.random() < .5:
            continue
        live, old = read(a), read(b) if os.path.exists(b) else b""
        if old[:64] != live[:64] and old[8:16] != live[8:16] and old:
            continue  # the slot was reused meanwhile
        if len(live) > 26 and live[26] & 1:  # compressed: flushed as a whole before it took the old file's name, so the disk has either of them
            out = live if R.random() < .5 or not old else old
        else:
            chance = R.choice([0, .5, .95])
            out = some_pages(live, old, lambda: R.random() < chance)
        with open(b, "wb") as o:
            o.write(out)


def volumes(data, shadow, R):
    """Those of files. A new one, and one that is gone, may or may not have been written down in the directory, which was not flushed since."""
    if not os.path.exists(shadow):
        return  # nor was the directory above them
    renamed = {f[5:] for f in os.listdir(shadow) if f.startswith(".new-") and os.path.exists(f"{shadow}/{f[5:]}")}   # (either is there as a whole)
    for f in os.listdir(shadow):
        path = f"{shadow}/{f}"
        if f.startswith(".new-"):
            os.rename(path, f"{shadow}/{f[5:]}") if R.random() < .5 else os.unlink(path)
        elif not os.path.exists(f"{data}/{f}") and R.random() < .5:
            os.unlink(path)
    for f in os.listdir(data) if os.path.exists(data) else []:
        a, b = f"{data}/{f}", f"{shadow}/{f}"
        if not os.path.exists(b) or f in renamed:
            continue
        live, old, chance = read(a), read(b), R.choice([0, .5, .95])
        out = some_pages(live, old, lambda: R.random() < chance)
        if len(live) > len(old):
            del out[R.choice([len(old), len(live), R.randrange(len(old), len(live) + 1)]):]   # what was flushed has kept its length
        with open(b, "wb") as o:
            o.write(out)
