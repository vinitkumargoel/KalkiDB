#!/usr/bin/env python3
"""Packs the dashboard's files, src/doors/web/*, into src/doors/web/packed, from where the build takes them. Run it after every change to them;
`cargo test packed` says when it was forgotten. The same after a merge that disagrees about files in packed.
The scripts share one scope, where a name that two of them declare stops the second as a whole, or replaces a
function without a word; with Node here, that is an error."""
import pathlib
import re
import shutil
import subprocess
import sys
import zlib

HERE = pathlib.Path(__file__).resolve().parent.parent / "src/doors/web"
scripts = re.findall(r'src="(\w+\.js)', (HERE / "index.html").read_text())
if shutil.which("node"):
    # (a module is as strict about functions as about the rest)
    whole = "\n".join((HERE / name).read_text() for name in scripts)
    check = subprocess.run(["node", "--input-type=module", "--check", "-"], input=whole, text=True, capture_output=True)
    if check.returncode:
        sys.exit("The scripts do not work together:\n" + check.stderr)
total = sum(f.stat().st_size for f in HERE.glob("*.woff2"))
for f in sorted(HERE.glob("*.*")):
    if f.suffix in (".html", ".css", ".js", ".svg"):
        packed = zlib.compress(f.read_bytes(), 9)
        (HERE / "packed" / (f.name + ".z")).write_bytes(packed)
        total += len(packed)
        print(f"{f.name}: {len(packed):,} bytes")
print(f"{total:,} bytes with the fonts")
