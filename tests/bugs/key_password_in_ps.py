"""The password of the TLS key needs a way in that other users of the machine can't read: a file, or a command line that is wiped."""
from tls_kit import *
k = kit()
s = Server(*encrypted(k), "--tlsCertificateKeyFilePassword", "HushHush")
seen = b"HushHush" in open(f"/proc/{s.p.pid}/cmdline", "rb").read()
other = "--tlsCertificateKeyFilePasswordFile" in subprocess.run([PROGRAM, "--help"], capture_output=True, text=True).stdout
verdict(seen and not other, "the password can be read in /proc/<pid>/cmdline, and there is no other way to give it")
