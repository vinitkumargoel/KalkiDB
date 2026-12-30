"""--backupKey and KALKIDB_ROOT_PASSWORD_FILE must refuse a file that others can read, or warn that it is "too open"."""
from tls_kit import *
f = servers.folder() + "/secret"
open(f, "w").write("k" * 48)
os.chmod(f, 0o644)
if starts("--replSet", "r", "--keyFile", f):
    setup("--keyFile takes it as well")
silent = lambda s: s and "too open" not in s.log()
bad = [n for n, o, e in (("--backupKey", ["--backupTo", servers.folder(), "--backupKey", f], None), ("KALKIDB_ROOT_PASSWORD_FILE", [], {"KALKIDB_ROOT_USERNAME": "a", "KALKIDB_ROOT_PASSWORD_FILE": f})) if silent(starts(*o, env=e))]
verdict(bad, f"taken without a word though every user of the machine can read it: {bad}", dead_ok=True)
