"""An address that names an authority (tlsCAFile) but not tls=true must be encrypted or refused, as the option --tlsCAFile is."""
from tls_kit import *
k = kit()
s = Server()
run = lambda *a: subprocess.run([PROGRAM, "status", *a], capture_output=True, timeout=30, env={"HOME": HOME}).returncode
if run("--host", "localhost", "--port", str(s.port), "--tlsCAFile", k["ca"]) == 0:
    setup("--tlsCAFile does not encrypt either")
verdict(run(f"mongodb://localhost:{s.port}/?tlsCAFile={k['ca']}") == 0, "it talks to a server without encryption")
