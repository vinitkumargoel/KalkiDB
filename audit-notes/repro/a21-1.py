from _c1 import expect
expect(31001, [
    ("fill", "function(){const a=[1,2,3]; a.fill(0,0,{valueOf(){a.length=0;return 3}}); return a.length}", 0),
    ("copyWithin", "function(){const a=[1,2,3]; a.copyWithin(0,1,{valueOf(){a.length=0;return 3}}); return a.length}", 0),
])
