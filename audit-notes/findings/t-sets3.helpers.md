# Helpers in t-sets3 files
- tests/security/certs.py:26 Certificates / :94 everything() - throwaway CAs, certificates, CRLs (needs cryptography); used by security/tls.py and dashboard.py
- tests/security/certs.py:83 der() - small DER element writer
- tests/mongotests/bson.mjs:253 encode / :263 decode / :362 compareDocs - full BSON codec and order, Decimal128 text and bytes (JavaScript)
- tests/mongotests/shell.mjs:38 Link, :174 signIn - OP_MSG wire client with SCRAM (JavaScript)
- tests/embedded/bridge.c - serves the library over the wire protocol so server tests can run against it
- tests/driverspecs/run.py:33 Server - one-member replica set per lane, built on harness Process/initiate

# Private re-implementations of generic jobs
- free port: tests/indexes/churn.py:40, tests/indexes/holes.py:72 (also tests/tls.py:29, tls.py:128, state.py:10, lookup.py:19, chaos/cluster.py:26) vs harness/servers.py:8
- server start + wait: indexes/churn.py:38, indexes/holes.py:73, mongotests/run.py:48 vs harness/servers.py:11
- certificates with openssl: harness/servers.py certificates() vs security/certs.py
