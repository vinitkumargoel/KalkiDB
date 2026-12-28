"""Array methods must not panic when an argument or a getter shrinks what they work on."""
from lab import *

fine = lambda r: not str(r).startswith("ERROR")
expect([
    ("fill", "function(){const a=[1,2,3]; a.fill(0,0,{valueOf(){a.length=0;return 3}}); return a.length}", 0),
    ("copyWithin", "function(){const a=[1,2,3]; a.copyWithin(0,1,{valueOf(){a.length=0;return 3}}); return a.length}", 0),
    ("slice of a getter", "function(){return Array.prototype.slice.call({get length(){return this.c?0:(this.c=1,5)}},2).length}", fine),
    ("slice, argument shrinks it", "function(){const o={length:5};return Array.prototype.slice.call(o,{valueOf(){o.length=0;return 2}}).length}", fine),
])
