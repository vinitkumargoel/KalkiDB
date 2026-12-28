"""A value the engine holds while a callback runs must survive the garbage collector."""
from lab import *

CHURN = "let k=[];for(let i=0;i<200000;i++){k.push({z:i})}k=null;const n=[];for(let i=0;i<50000;i++)n.push({other:i});"
DROP = "a.length=0;x=null;arguments[0]=null;" + CHURN
FN = "function(){const a=[{v:1}];const r=a.%s(function(x){" + DROP + "return true});return %s}"
# only what the reviver puts there itself can be collected: what the parser made is held until the parse ends
REVIVE = ("function(){let top,ok;JSON.parse('[0,1]',function(k,v){if(k==='0'&&v===0){top=this;this[1]=[{x:1}]}"
          "if(k==='x'){top[1]=null;top=null;" + CHURN + "}if(k==='0'&&v!==0){ok=Array.isArray(this)&&this.length===1}return v});return ok}")
SORT = "function(){const a=[{v:2},{v:1}];a.sort(function(x,y){a.length=0;x=y=null;arguments[0]=arguments[1]=null;" + CHURN + "return 1});return a.map(e=>e&&e.v)}"
expect([
    ("find", FN % ("find", "r&&r.v"), 1),
    ("filter", FN % ("filter", "r[0]&&r[0].v"), 1),
    ("findLast", FN % ("findLast", "r&&r.v"), 1),
    ("JSON.parse reviver", REVIVE, True),
    ("sort", SORT, lambda r: sorted(r or [], key=str) == [1, 2]),
])
