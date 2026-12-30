"""--tlsMode requireTLS and its older name --sslMode with another value: must be refused, as an option given twice is."""
from tls_kit import *
k = kit()
s = starts(*encrypted(k), "--tlsAllowConnectionsWithoutCertificates", "--sslMode", "allowSSL")
verdict(s and writes(s), "the older name takes requireTLS back, and nothing is said", dead_ok=True)
