from _c1 import expect
ok = lambda r: r == 5 or "TypeError" in str(r)
expect(31005, [
    ("defineProperty", "function(){const a=[1];Object.defineProperty(a,0,{get(){return 5}});return a[0]}", ok),
    ("__defineGetter__", "function(){const a=[1];a.__defineGetter__(0,()=>5);return a[0]}", ok),
])
