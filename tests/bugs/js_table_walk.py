"""A walk over a Map or Set must reach entries added after the last ones were deleted."""
from lab import *

expect([
    ("for of", "function(){const s=new Set([1]),o=[];for(const x of s){o.push(x);s.delete(x);if(x<3)s.add(x+1)}return o}", [1, 2, 3]),
    ("forEach", "function(){const s=new Set([1]),o=[];s.forEach(x=>{o.push(x);s.delete(x);if(x<3)s.add(x+1)});return o}", [1, 2, 3]),
    ("map", "function(){const s=new Map([[1,1]]),o=[];for(const [x] of s){o.push(x);s.delete(x);if(x<3)s.set(x+1,1)}return o}", [1, 2, 3]),
])
