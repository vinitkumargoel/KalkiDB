"""An accessor on an array index must not leave the internal getter/setter pair as the item."""
from lab import *

ok = lambda r: r == 5 or str(r).startswith("ERROR") and "internal error" not in str(r)
expect([
    ("defineProperty", "function(){const a=[1];Object.defineProperty(a,0,{get(){return 5}});return a[0]}", ok),
    ("__defineGetter__", "function(){const a=[1];a.__defineGetter__(0,()=>5);return a[0]}", ok),
])
