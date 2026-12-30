"""Options about encryption without --tlsMode must be refused, as those with a file are."""
from tls_kit import *
bad = [o for o in (["--tlsDisabledProtocols", "TLS1_2"], ["--tlsAllowConnectionsWithoutCertificates"], ["--tlsClusterPassword", "x"]) if starts(*o)]
verdict(bad, f"starts without encryption and says nothing: {bad}", dead_ok=True)
