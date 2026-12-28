"""The first createUser must take authenticationRestrictions: null, as later ones do."""
from lab import *

s = Server("--auth")
r = attempt(s.c.admin.command, "createUser", "a", pwd="pw", roles=["root"], authenticationRestrictions=None)
print(r)
verdict(isinstance(r, str), "authenticationRestrictions: null on the first user")
