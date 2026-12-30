"""An empty value, as an unset variable leaves it, must not count as an option that was not given."""
from tls_kit import *
k = kit()
bad = [o for o in (["--tlsCRLFile", ""], ["--tlsClusterCAFile", ""], ["--tlsDisabledProtocols", ""]) if starts(*encrypted(k), *o)]
bad += [o for o in (["--replSet", ""],) if starts(*o)]
verdict(bad, f"ignored without a word: {bad}", dead_ok=True)
