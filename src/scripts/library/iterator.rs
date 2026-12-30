//! Iterators, generators and promises for scripts.
use crate::scripts::library::{Spec, What, f, getter, js, snippet, w};
use crate::scripts::run::Mode;
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, DATA, Kind};
use crate::scripts::vm::{Js, R};

pub fn step(js: &mut Js, v: Val, done: bool) -> R<Val> {
    let o = js.plain()?;
    js.define(o, key::VALUE, v, DATA)?;
    js.define(o, key::DONE, Bool(done), DATA)?;
    Ok(Obj(o))
}
pub(super) static ITER_PROTO: &[Spec] = &[
    f("next", 0, |js, this, _| {
        let Obj(o) = this else { return js.type_error("next method called on incompatible receiver") };
        if !matches!(js.o(o).kind, Kind::Iter(_)) {
            return js.type_error("next method called on incompatible Object");
        }
        let v = js.iter_next(o)?;
        step(js, v.unwrap_or(Undef), v.is_none())
    }),
    f("@@iterator", 0, |_, this, _| Ok(this)),
    getter("@@toStringTag", |js, this, _| {
        let of = match this {
            Obj(o) => match &js.o(o).kind {
                Kind::Iter(i) => i.of,
                _ => Undef,
            },
            _ => Undef,
        };
        let n = match of {
            Str(_) => "String Iterator".into(),
            Obj(o) => format!("{} Iterator", js.class_name(o)),
            _ => "Iterator".into(),
        };
        js.str(&n)
    }),
    js("map", "function map(f){const t=this;return function*(){let i=0;for(const x of t)yield f(x,i++)}()}"),
    js("filter", "function filter(f){const t=this;return function*(){let i=0;for(const x of t)if(f(x,i++))yield x}()}"),
    js("take", "function take(n){const t=this;return function*(){let i=0;if(n>0)for(const x of t){yield x;if(++i>=n)return}}()}"),
    js("drop", "function drop(n){const t=this;return function*(){let i=0;for(const x of t)if(i++>=n)yield x}()}"),
    js("flatMap", "function flatMap(f){const t=this;return function*(){let i=0;for(const x of t)yield* f(x,i++)}()}"),
    js("toArray", "function toArray(){return [...this]}"),
    js("forEach", "function forEach(f){let i=0;for(const x of this)f(x,i++)}"),
    js("some", "function some(f){let i=0;for(const x of this)if(f(x,i++))return true;return false}"),
    js("every", "function every(f){let i=0;for(const x of this)if(!f(x,i++))return false;return true}"),
    js("find", "function find(f){let i=0;for(const x of this)if(f(x,i++))return x}"),
    js(
        "reduce",
        "function reduce(f,...a){let i=0,has=a.length>0,r=a[0];for(const x of this){if(has)r=f(r,x,i);else{r=x;has=true}i++}if(!has)throw new TypeError('reduce of empty iterator with no initial value');return r}",
    ),
];
fn generate(js: &mut Js, this: Val, a: &Args, mode: Mode) -> R<Val> {
    let Obj(g) = this else { return js.type_error("next method called on incompatible receiver") };
    let v = js.resume(g, mode, a.at(js, 0))?;
    let done = js.gen_done(g);
    step(js, v, done)
}
pub(super) static GEN_PROTO: &[Spec] = &[
    f("next", 1, |js, this, a| generate(js, this, a, Mode::Next)),
    f("return", 1, |js, this, a| generate(js, this, a, Mode::Return)),
    f("throw", 1, |js, this, a| generate(js, this, a, Mode::Throw)),
    w("@@toStringTag", What::Str("Generator")),
];
/// Runs an async function: a generator that gives out what it waits for.
pub fn run_async(js: &mut Js, g: Val) -> R<Val> {
    let f = snippet(js, "g=>new Promise((ok,no)=>{const go=(m,v)=>{let r;try{r=g[m](v)}catch(e){return no(e)}if(r.done)ok(r.value);else Promise.resolve(r.value).then(v=>go('next',v),e=>go('throw',e))};go('next')})")?;
    js.call(f, Undef, &[g])
}
pub(super) const PROMISE: &str = "class Promise{
#s=0;#v;#w=[];
constructor(f){
 if(typeof f!='function')throw new TypeError('Argument 1 of Promise.constructor is not an object');
 let over=false;const once=g=>v=>{if(!over){over=true;g(v)}};
 const no=v=>this.#end(2,v),ok=v=>{
  if(v===this)return no(new TypeError('A promise cannot be resolved with itself.'));
  if(v!==null&&(typeof v=='object'||typeof v=='function')){
   let t;try{t=v.then}catch(e){return no(e)}
   if(typeof t=='function'){__job(()=>{let d=false;try{t.call(v,x=>{if(!d){d=true;ok(x)}},x=>{if(!d){d=true;no(x)}})}catch(e){if(!d){d=true;no(e)}}});return}
  }
  this.#end(1,v)};
 try{f(once(ok),once(no))}catch(e){once(no)(e)}
}
#end(s,v){if(this.#s)return;this.#s=s;this.#v=v;for(const w of this.#w)__job(w);this.#w=[]}
then(a,b){return new Promise((ok,no)=>{const run=()=>{const f=this.#s==1?a:b;if(typeof f!='function')return this.#s==1?ok(this.#v):no(this.#v);let r;try{r=f(this.#v)}catch(e){return no(e)}ok(r)};if(this.#s)__job(run);else this.#w.push(run)})}
catch(b){return this.then(undefined,b)}
finally(f){return this.then(v=>Promise.resolve(f()).then(()=>v),e=>Promise.resolve(f()).then(()=>{throw e}))}
get [Symbol.toStringTag](){return 'Promise'}
static resolve(v){return v instanceof Promise?v:new Promise(ok=>ok(v))}
static reject(v){return new Promise((ok,no)=>no(v))}
static all(l){return new Promise((ok,no)=>{const r=[];let n=0,i=0;for(const p of l){const j=i++;n++;Promise.resolve(p).then(v=>{r[j]=v;if(!--n)ok(r)},no)}if(!i)ok(r)})}
static allSettled(l){return Promise.all([...l].map(p=>Promise.resolve(p).then(value=>({status:'fulfilled',value}),reason=>({status:'rejected',reason}))))}
static race(l){return new Promise((ok,no)=>{for(const p of l)Promise.resolve(p).then(ok,no)})}
static any(l){return new Promise((ok,no)=>{const r=[];let n=0,i=0;for(const p of l){const j=i++;n++;Promise.resolve(p).then(ok,e=>{r[j]=e;if(!--n)no(new AggregateError(r,'No Promise in Promise.any was resolved'))})}if(!i)no(new AggregateError(r,'No Promise in Promise.any was resolved'))})}
static withResolvers(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b});return {promise,resolve,reject}}
}";
