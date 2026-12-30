"""Where a certificate is the only protection (no --auth), the dashboard must not run commands for who has none."""
import http.client, ssl
from tls_kit import *
k = kit()
at = port()
if starts(*encrypted(k), "--dashboard", f"127.0.0.1:{at}"):
    verdict(True, "it starts a dashboard that asks nobody who they are")
# without the option there is one as a rule, 1000 above the port
s = Server(*encrypted(k))
at = s.port + 1000
if writes(s, tls=True, tlsCAFile=k["ca"]):
    setup("the database's own port takes clients without a certificate")
try:
    c = http.client.HTTPSConnection("localhost", at, context=ssl.create_default_context(cafile=k["ca"]), timeout=20)
    c.request("POST", "/api/command", bson.encode({"listDatabases": 1, "$db": "admin"}), {"Content-Type": "application/bson"})
    r = c.getresponse()
    got = r.status == 200 and bson.decode(r.read()).get("ok") == 1
except OSError as e:
    got = False
verdict(got, "commands run through the dashboard without a certificate", dead_ok=True)
