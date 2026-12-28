"""A closure in an arrow function's default value must not spoil what it captures."""
from lab import *

expect([
    ("own parameter", "function(){return ((a, f = () => a) => a)(1)}", 1),
    ("own parameter, used by a call", "function(){return ((x, y = [1].map(v => v + x)) => x + y[0])(5)}", 11),
    ("the closure sees it", "function(){return ((a, f = () => a) => f())(2)}", 2),
    ("async", "function(){let r=0;(async (a, f = () => a) => {r=a+f()})(3);return r}", 6),
    ("one parameter of an outer function", "function(){const z=7;return ((f = () => z) => f())()}", 7),
])
