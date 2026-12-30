"""kalkidb status --tlsAllowInvalidCertificates=false must not accept a server whose certificate does not hold."""
from tls_kit import *
k = kit()
s = Server(*encrypted(k), "--tlsAllowConnectionsWithoutCertificates")
run = lambda *more: subprocess.run([PROGRAM, "status", "--host", "localhost", "--port", str(s.port), *more], capture_output=True, timeout=30, env={"HOME": HOME}).returncode
if run("--tlsCAFile", k["ca"]) != 0 or run("--tlsCAFile", k["stranger_ca"]) == 0:
    setup("the authority does not decide here")
verdict(run("--tlsCAFile", k["stranger_ca"], "--tlsAllowInvalidCertificates=false") == 0, "a server that nobody vouches for is accepted")
