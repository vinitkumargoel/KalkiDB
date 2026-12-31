"""A first user that the environment names wrongly, or with empty values, must stop the start and not leave the server open."""
from tls_kit import *
right = starts("--bind_ip", "127.0.0.1", env={"KALKIDB_ROOT_USERNAME": "a", "KALKIDB_ROOT_PASSWORD": "b"})
if not right or writes(right):
    setup("the right names do not turn the sign-in on")
bad = []
for env in ({"KALKIDB_ROOT_USERNAME": "", "KALKIDB_ROOT_PASSWORD": ""}, {"KALKIDB_ROOT_USER": "a", "KALKIDB_ROOT_PASS": "b"}):
    s = starts(env=env)
    if s and writes(s):
        bad.append(env)
verdict(bad, f"open to all with {bad}", dead_ok=True)
