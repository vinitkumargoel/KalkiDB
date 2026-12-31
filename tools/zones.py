#!/usr/bin/env python3
"""Makes src/types/zones.bin, the time zones that the program carries for systems without any of their own (src/types/zone.rs).
usage: tools/zones.py <directory>     a zoneinfo directory, as the packages tzdata and tzdata-legacy of Debian or Ubuntu have it:
    apt-get download tzdata tzdata-legacy && for f in tzdata*.deb; do dpkg-deb -x $f zones; done && tools/zones.py zones/usr/share/zoneinfo

Take it from there and not from PyPI's tzdata: Debian keeps what zones had of their own before 1970, as MongoDB does, where others have
merged about 90 of them into their neighbours. The data is the IANA's (https://www.iana.org/time-zones), in the public domain.

The file: the length of the list, the list ("<name> <start> <length>" on each line), the size of all zones, and these packed with zlib.
Zones with the same content are there once. Numbers have 4 bytes, the lowest first."""
import pathlib
import sys
import zlib

if len(sys.argv) != 2:
    sys.exit(__doc__)
top = pathlib.Path(sys.argv[1])
names, data, at = [], b"", {}
for f in sorted(p for p in top.rglob("*") if p.is_file()):
    b, name = f.read_bytes(), f.relative_to(top).as_posix()
    if b[:4] != b"TZif" or name.startswith(("posix/", "right/")):
        continue
    if b not in at:
        at[b] = len(data)
        data += b
    names.append(f"{name} {at[b]} {len(b)}\n")
names, packed = "".join(names).encode(), zlib.compress(data, 9)
out = pathlib.Path(__file__).resolve().parent.parent / "src/types/zones.bin"
out.write_bytes(len(names).to_bytes(4, "little") + names + len(data).to_bytes(4, "little") + packed)
print(f"{len(at)} zones, {names.count(10)} names: {len(data):,} bytes, {out.stat().st_size:,} in the program")
