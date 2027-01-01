"""Where clients of the database need a certificate and those of the web doors do not, the start says so. So it does of a key's password on the command line."""
from tls_kit import *

k = kit()
s = Server(*encrypted(k), "--auth", "--http", f"127.0.0.1:{port()}", "--tlsCertificateKeyFilePassword", "HushHush")
log = s.log()
print(log[:1500])
verdict("--http" not in log.split("options:")[0] + log.split("options:")[1].split("\n", 1)[1] or "command line" not in log or "HushHush" in log, "the start says nothing of it")
