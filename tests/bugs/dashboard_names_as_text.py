"""The names of databases, collections, indexes and search indexes stand in the dashboard's pages as text: each goes through esc()."""
import re, zlib
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash = port()
s = Server("--dashboard", f"127.0.0.1:{dash}")
page = dashboard.Web(dash).send("/")[2].decode()
code = ""
for f in set(re.findall(r'(?:src|href)="/?([\w./-]+\.js)[^"]*"', page)) | {"app.js"}:
    status, head, body = dashboard.Web(dash).send("/" + f, headers={"Accept-Encoding": "identity"})
    code += (zlib.decompress(body, -15) if head["Content-Encoding"] == "deflate" else body).decode() if status == 200 else ""
found = re.findall(r"dbMenu\(`[^`]*`", code)
if len(found) < 3:
    setup(f"the pages are made in another way now: {len(code)} letters, {found}")
bare = [f for f in found if re.search(r"\$\{(?!esc\()", f)]
print(*bare, sep="\n")
verdict(bool(bare), f"{len(bare)} names go into a page as they are" if bare else "all as text")
