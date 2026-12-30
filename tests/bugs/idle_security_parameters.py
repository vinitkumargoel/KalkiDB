"""Parameters that promise protection and do nothing must be refused."""
from tls_kit import *
bad = [p for p in ("opensslCipherConfig=ECDHE-RSA-AES256-GCM-SHA384", "opensslCipherSuiteConfig=TLS_AES_256_GCM_SHA384", "tlsWithholdClientCertificate=true") if starts("--setParameter", p)]
k = kit()
s = Server(*encrypted(k))
c = s.client(tls=True, tlsCAFile=k["ca"], tlsCertificateKeyFile=k["client"])
if not isinstance(attempt(c.admin.command, "setParameter", 1, clusterAuthMode="x509"), str):
    bad.append("clusterAuthMode")
verdict(bad, f"taken without effect: {bad}", dead_ok=True)
