"""eval must take a comment after the last semicolon."""
from lab import *

expect([
    (e, "function(){return eval(%r)}" % e, 1) for e in ("1; // done", "1; /* a */", "1 // done", "var x=1; x; <!-- c", "1;\n// a\n")
])
