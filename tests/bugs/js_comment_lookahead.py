"""A comment must be allowed wherever the parser looks ahead."""
from lab import *

expect([
    (b, "function(){" + b + "}", 1) for b in (
        "let /*n*/ x = 1; return x", "return ((/*n*/) => 1)()", "return (() /*n*/ => 1)()", "l /*n*/: for (;;) { break l } return 1",
        "for (let /*n*/ i = 0; i < 1; i++) {} return 1", "return (async /*n*/ () => 1) ? 1 : 0", "return ((a, /*n*/) /*m*/ => a)(1)",
        "return ((...a /*)*/) => a[0])(1)", "return (async (a = ')' /* ) */) => 1) ? 1 : 0", "const o={get /*n*/ a(){return 1}}; return o.a",
        "class A { static /*n*/ b(){return 1} } return A.b()", "return (async x /*n*/ => 1) ? 1 : 0",
        "var async=1; async /*\n*/ \n y => 1; return async")
])
