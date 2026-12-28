"""Numbers in error messages have six digits, as C's %g writes them, not all that a double has."""
from lab import *

s = Server()
r = attempt(s.c.t.command, "delete", "c", deletes=[{"q": {}, "limit": 1.2345678}])
print(r)
text = str(r)
verdict("Got 1.23457" not in text, "the limit of a delete in its error message")
