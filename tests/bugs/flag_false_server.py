"""--tlsAllow...=false must not switch the leniency on: refused, or read as false."""
from tls_kit import *
k = kit()
way = {"tls": True, "tlsCAFile": k["ca"]}
plain = Server(*encrypted(k))
if writes(plain, **way) or not writes(plain, **way, tlsCertificateKeyFile=k["client"]):
    setup("certificates do not decide here")
bad = []
for flag, more in (("--tlsAllowInvalidCertificates=false", {"tlsCertificateKeyFile": k["stranger"]}), ("--tlsAllowConnectionsWithoutCertificates=false", {})):
    s = starts(*encrypted(k), flag)
    if s and writes(s, **way, **more):
        bad.append(flag)
verdict(bad, f"flags with =false that let strangers in: {bad}")
