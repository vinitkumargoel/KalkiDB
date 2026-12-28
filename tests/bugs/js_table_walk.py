"""A walk over a Map or Set must reach entries added after the last ones were deleted."""
from lab import *

expect([
    ("clear and add during a walk", "function(){const s=new Set([1,2]),o=[];for(const x of s){o.push(x);if(x==1){s.clear();s.add(5)}}return o}", [1, 5]),
    ("emptied between two steps", "function(){const s=new Set([1]),i=s.values(),o=[i.next().value];s.delete(1);s.add(2);s.add(3);for(const x of i)o.push(x);return o}", [1, 2, 3]),
    ("for of", "function(){const s=new Set([1]),o=[];for(const x of s){o.push(x);s.delete(x);if(x<3)s.add(x+1)}return o}", [1, 2, 3]),
    ("forEach", "function(){const s=new Set([1]),o=[];s.forEach(x=>{o.push(x);s.delete(x);if(x<3)s.add(x+1)});return o}", [1, 2, 3]),
    ("map", "function(){const s=new Map([[1,1]]),o=[];for(const [x] of s){o.push(x);s.delete(x);if(x<3)s.set(x+1,1)}return o}", [1, 2, 3]),
])
