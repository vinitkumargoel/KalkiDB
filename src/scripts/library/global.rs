//! The global names that scripts find.
use crate::scripts::library::iterator::PROMISE;
use crate::scripts::library::number::{MATH, parse_float, parse_int};
use crate::scripts::library::{Class, Spec, What, c, date, document, encode, f, js, json, mongo, tojson, w};
use crate::scripts::program;
use crate::scripts::vm::value::Val::*;
use crate::scripts::vm::value::{FIXED, Kind};
use crate::scripts::vm::{JOB, Js, MAX_HEAP, R};

/// Makes the object of the global variables, if it is not there yet.
pub fn globals(js: &mut Js) -> R<()> {
    if js.vm.global == 0 {
        let p = js.proto(Class::Object)?;
        js.vm.global = js.lazy_obj(Kind::Plain, p, GLOBALS)?;
        js.vm.objs[js.vm.global as usize].flags &= !FIXED;
    }
    Ok(())
}

pub static GLOBALS: &[Spec] = &[
    w("undefined", What::Undef),
    w("NaN", What::Num(f64::NAN)),
    w("Infinity", What::Num(f64::INFINITY)),
    w("globalThis", What::Global),
    c("Object", Class::Object),
    c("Function", Class::Function),
    c("Array", Class::Array),
    c("String", Class::String),
    c("Number", Class::Number),
    c("Boolean", Class::Boolean),
    c("Symbol", Class::Symbol),
    c("BigInt", Class::BigInt),
    c("Date", Class::Date),
    c("RegExp", Class::RegExp),
    c("Map", Class::Map),
    c("Set", Class::Set),
    c("WeakMap", Class::WeakMap),
    c("WeakSet", Class::WeakSet),
    c("Error", Class::Error),
    c("TypeError", Class::TypeError),
    c("RangeError", Class::RangeError),
    c("ReferenceError", Class::ReferenceError),
    c("SyntaxError", Class::SyntaxError),
    c("EvalError", Class::EvalError),
    c("URIError", Class::URIError),
    c("InternalError", Class::InternalError),
    c("AggregateError", Class::AggregateError),
    js("Promise", PROMISE),
    w("Math", What::Obj(MATH)),
    w("JSON", What::Obj(json::JSON)),
    f("parseInt", 2, parse_int),
    f("parseFloat", 1, parse_float),
    f("isNaN", 1, |js, _, a| Ok(Bool(js.to_number(a.at(js, 0))?.is_nan()))),
    f("isFinite", 1, |js, _, a| Ok(Bool(js.to_number(a.at(js, 0))?.is_finite()))),
    f("eval", 1, |js, this, a| match a.at(js, 0) {
        Str(s) => {
            let t = js.string(s)?;
            program::eval(js, this, &t)
        }
        v => Ok(v),
    }),
    f("encodeURIComponent", 1, |js, _, a| encode::encode(js, a, "-_.!~*'()")),
    f("encodeURI", 1, |js, _, a| encode::encode(js, a, "-_.!~*'();/?:@&=+$,#")),
    f("decodeURIComponent", 1, |js, _, a| encode::decode(js, a, "")),
    f("decodeURI", 1, |js, _, a| encode::decode(js, a, ";/?:@&=+$,#")),
    f("escape", 1, encode::escape),
    f("unescape", 1, encode::unescape),
    f("__job", 1, |js, _, a| {
        let j = [a.at(js, 0), a.at(js, 1)];
        js.grow(JOB)?;
        js.vm.jobs.push_back(j);
        Ok(Undef)
    }),
    c("ObjectId", Class::ObjectId),
    c("NumberLong", Class::NumberLong),
    c("NumberInt", Class::NumberInt),
    c("NumberDecimal", Class::NumberDecimal),
    c("BinData", Class::BinData),
    c("Timestamp", Class::Timestamp),
    c("MinKey", Class::MinKey),
    c("MaxKey", Class::MaxKey),
    c("DBRef", Class::DbRef),
    c("DBPointer", Class::DbPointer),
    c("Code", Class::Code),
    f("UUID", 1, mongo::uuid),
    f("HexData", 2, mongo::hex_data),
    f("MD5", 1, mongo::md5_data),
    f("hex_md5", 1, mongo::hex_md5),
    f("ISODate", 1, date::iso_date),
    f("tojson", 1, tojson::tojson),
    f("tojsonObject", 1, tojson::tojson),
    js("tojsononeline", "function(x){return tojson(x,' ',true)}"),
    js(
        "toJsonForLog",
        "function(x){const up=[];return JSON.stringify(x,function(k,v){if(v===undefined)return {$undefined:true};if(v instanceof Error)return {$error:v.message};if(v instanceof Map)return {$map:[...v]};if(v instanceof Set)return {$set:[...v]};if(this[k] instanceof Date)return {$date:this[k].toISOString().replace('Z','+00:00')};if(typeof v!='object'||v===null)return v;while(up.length&&up.at(-1)!==this)up.pop();if(up.includes(v))return '[recursive]';up.push(v);return v})}",
    ),
    f("print", 0, |_, _, _| Ok(Undef)),
    f("printjson", 1, |_, _, _| Ok(Undef)),
    f("gc", 0, |_, _, _| Ok(Undef)),
    f("sleep", 1, |js, _, a| {
        // on a thread of its own, as other clients would sleep too, and in small steps, so that it can be ended
        crate::base::work::pool()?;
        let ms = js.to_number(a.at(js, 0))?.clamp(0.0, 1e9);
        if ms > 0.0 && crate::base::work::movable() {
            crate::base::work::stop(crate::base::err::OFFLOAD); // never on a network thread, whose other clients would wait too
            crate::base::work::check()?;
        }
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
        while std::time::Instant::now() < end {
            std::thread::sleep((end - std::time::Instant::now()).min(std::time::Duration::from_millis(5)));
            crate::base::work::look()?;
        }
        Ok(Undef)
    }),
    f("version", 0, |js, _, _| js.str("9.0.9")),
    js("buildInfo", "function buildInfo(){return {}}"),
    f("getJSHeapLimitMB", 0, |_, _, _| Ok(Num((MAX_HEAP >> 20) as f64))),
    f("bsonWoCompare", 2, |js, _, a| document::compare(js, a, false)),
    f("bsonUnorderedFieldsCompare", 2, |js, _, a| document::compare(js, a, true)),
    f("bsonBinaryEqual", 2, document::binary_equal),
    js("bsonObjToArray", "function bsonObjToArray(o){return Object.values(o)}"),
    f("bsonToBase64", 1, document::to_base64),
    js("bsonGetImmutable", "function bsonGetImmutable(o){return Object.freeze(o)}"),
    js("isString", "function(x){return typeof x=='string'}"),
    js("isNumber", "function(x){return typeof x=='number'}"),
    js("isObject", "function(x){return typeof x=='object'}"),
    js("_processMsg", "function _processMsg(m){if(typeof m=='function')m=m();return typeof m=='object'?tojson(m):m}"),
    js("doassert", "function doassert(m){throw Error(_processMsg(m))}"),
    js("formatErrorMsg", "function formatErrorMsg(m,a={},f=tojson){for(const [k,v] of Object.entries(a))m=m.replaceAll('{'+k+'}',f(v));return m}"),
    js("_buildAssertionMessage", "function _buildAssertionMessage(m,p){return (p||'')+(p&&m?' : ':'')+(m?_processMsg(m):'')}"),
    js("_doassert", "function _doassert(m,p,a){doassert(_buildAssertionMessage(m,formatErrorMsg(p,a,tojson)))}"),
    js("friendlyEqual", "function friendlyEqual(a,b){if(a==b)return true;const t=x=>tojson(x,false,true),c=s=>s.replace(/NumberInt\\((-?\\d+)\\)/g,'$1');a=t(a);b=t(b);return a==b||c(a)==c(b)}"),
    js("_isEq", "function _isEq(a,b){return a==b||a!=null&&b!=null&&friendlyEqual(a,b)}"),
    js(
        "assert",
        "(()=>{function assert(v,m,a){if(!v)_doassert(m,'assert failed',a)}
const add=(n,f)=>Object.defineProperty(assert,n,{value:f});
add('eq',(a,b,m,t)=>{if(!_isEq(a,b))_doassert(m,`[{a}] and [{b}] are not equal`,{a,b})});
add('neq',(a,b,m,t)=>{if(_isEq(a,b))_doassert(m,`[{a}] and [{b}] are equal`,{a,b})});
for(const [n,w,f] of [['lt','<',(a,b)=>a<b],['lte','<=',(a,b)=>a<=b],['gt','>',(a,b)=>a>b],['gte','>=',(a,b)=>a>=b]])add(n,(a,b,m)=>{if(!f(a,b))_doassert(m,`[{a}] is not ${n=='lt'?'less than':n=='lte'?'less than or eq':n=='gt'?'greater than':'greater than or eq'} [{b}]`,{a,b})});
add('contains',(x,l,m)=>{if(!l.some(y=>_isEq(x,y)))_doassert(m,`[{x}] was not in [{l}]`,{x,l})});
add('isnull',(x,m)=>{if(x!=null)_doassert(m,'supposed to be null but was {x}',{x})});
add('throws',(f,p,m)=>{let e;try{f.apply(null,p)}catch(x){e=x}if(!e)_doassert(m,'did not throw exception',{});return e});
add('doesNotThrow',(f,p,m)=>{try{return f.apply(null,p)}catch(e){_doassert(m,'threw unexpected exception: {e}',{e:''+e})}});
return assert})()",
    ),
    js("assertThrowsHelper", "function assertThrowsHelper(f,p){try{f.apply(null,p||[])}catch(e){return e}_doassert('did not throw exception')}"),
];
