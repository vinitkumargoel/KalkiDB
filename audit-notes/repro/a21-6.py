from _c1 import expect
churn = "let k=[];for(let i=0;i<200000;i++){k.push({z:i})}k=null;const n=[];for(let i=0;i<50000;i++)n.push({other:i});"
expect(31006, [
    ("control, no garbage", "function(){const a=[{v:1}];const r=a.find(function(x){a.length=0;x=null;arguments[0]=null;return true});return r&&r.v}", 1),
    ("find", "function(){const a=[{v:1}];const r=a.find(function(x){a.length=0;x=null;arguments[0]=null;%s return true});return r&&r.v}" % churn, 1),
    ("filter", "function(){const a=[{v:1}];const r=a.filter(function(x){a.length=0;x=null;arguments[0]=null;%s return true});return r[0]&&r[0].v}" % churn, 1),
    ("findLast", "function(){const a=[{v:1}];const r=a.findLast(function(x){a.length=0;x=null;arguments[0]=null;%s return true});return r&&r.v}" % churn, 1),
])
