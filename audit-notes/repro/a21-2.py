from _c1 import expect
expect(31002, [
    ("slice of a getter", "function(){return Array.prototype.slice.call({get length(){return this.c?0:(this.c=1,5)}},2).length}", lambda r: not str(r).startswith("ERROR")),
    ("slice, argument shrinks it", "function(){const o={length:5};return Array.prototype.slice.call(o,{valueOf(){o.length=0;return 2}}).length}", lambda r: not str(r).startswith("ERROR")),
])
