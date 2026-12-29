#!/usr/bin/env python3
"""Packs the dashboard's files, src/doors/web/*, into src/doors/web/packed, from where the build takes them. Run it after every change to them;
`cargo test packed` says when it was forgotten."""
import pathlib
import zlib

HERE = pathlib.Path(__file__).resolve().parent.parent / "src/doors/web"
total = (HERE / "inter.woff2").stat().st_size
for f in sorted(HERE.glob("*.*")):
    if f.suffix in (".html", ".css", ".js", ".svg"):
        packed = zlib.compress(f.read_bytes(), 9)
        (HERE / "packed" / (f.name + ".z")).write_bytes(packed)
        total += len(packed)
        print(f"{f.name}: {len(packed):,} bytes")
print(f"{total:,} bytes with the font")
