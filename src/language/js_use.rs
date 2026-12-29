//! Where expressions use JavaScript: $function, and the $accumulator of a group.
use crate::types::show;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex};
use crate::types::pack::{self, Unpack};
use crate::scripts::function::{Func, failed};
use crate::base::work;

#[derive(Debug, Clone)]
pub enum Call {
    /// Source that does not compile is an error only once it runs.
    Function(Res<Func>, Ex),
    Acc {
        init: Res<Func>,
        init_args: Ex,
        accumulate: Res<Func>,
        args: Ex,
        finalize: Option<Res<Func>>,
    },
}
/// A group's state: what init and accumulate returned, and documents not looked at yet.
#[derive(Default)]
pub struct State {
    now: Option<V<'static>>,
    /// The group's key, which the arguments of init can use.
    key: V0,
    waiting: Vec<V<'static>>,
    size: usize,
}
impl State {
    /// Memory it holds.
    pub fn size(&self) -> usize {
        self.size
    }
    /// Everything but the group's key, which `start` is given again.
    pub fn save(&self, o: &mut Vec<u8>) {
        pack::num(o, self.size as u64);
        o.push(self.now.is_some() as u8);
        self.now.iter().chain(&self.waiting).for_each(|v| pack::value(o, &v.el()));
    }
    /// Takes all that is left in `r`.
    pub fn load(&mut self, r: &mut Unpack) {
        self.size = r.num() as usize;
        self.now = (r.byte() != 0).then(|| r.value().owned());
        while !r.is_empty() {
            self.waiting.push(r.value().owned());
        }
    }
}
struct V0(V<'static>);
impl Default for V0 {
    fn default() -> V0 {
        V0(V::missing())
    }
}
/// Documents taken together, so that their state stays in the script for as long.
const BATCH: usize = 512;
const BATCH_BYTES: usize = 64 << 10;

fn source(e: &El) -> Option<String> {
    matches!(e.t, STR | CODE).then(|| String::from_utf8_lossy(e.str_bytes()).into_owned())
}
fn constant(e: &El) -> Res<V<'static>> {
    match crate::pipeline::stage::constant(e)? {
        Some(v) => Ok(v),
        None => err(0, ""),
    }
}
impl Call {
    pub fn function(e: &El) -> Res<Call> {
        if e.t != DOC {
            return err(31260, format!("$function requires an object as an argument, found: {}", type_name(e.t)));
        }
        let part = |k: &str| get(e.v, k.as_bytes());
        let Some(body) = part("body") else { return err(31261, "The body function must be specified.") };
        let body = match body.t {
            CODE => V::new(CODE, body.v),
            _ => match expr::parse(&body)? {
                Ex::Const(v) if !matches!(body.t, DOC | ARRAY) || body.t == DOC && is_empty(body.v) || get(body.v, b"$literal").is_some() => v,
                _ => return err(31432, "The body function must be a constant expression"),
            },
        };
        let Some(src) = source(&body.el()) else { return err(31262, "The body function must evaluate to type string or code") };
        let Some(args) = part("args") else { return err(31263, "The args field must be specified.") };
        let args = expr::parse(&args)?;
        match part("lang") {
            None => return err(31418, "The lang field must be specified."),
            Some(l) if l.as_str() != Some("js") => return err(31419, "Currently the only supported language specifier is 'js'."),
            _ => {}
        }
        // what a mapReduce stores its results with sees the global variables of that command
        let f = part("_scope").filter(|s| s.t == DOC).map_or_else(|| Func::new(&src), |s| Func::scoped(&src, s.v));
        Ok(Call::Function(f, args))
    }
    pub fn accumulator(e: &El) -> Res<Call> {
        if e.t != DOC {
            return err(4544703, format!("$accumulator expects an object as an argument; found: {}", type_name(e.t)));
        }
        let (mut init, mut accumulate, mut merge, mut finalize) = (None, None, None, None);
        let (mut init_args, mut args) = (None, None);
        for x in iter(e.v) {
            let k = crate::types::bson::key_str(x.key)?;
            let to = match k {
                "init" => &mut init,
                "accumulate" => &mut accumulate,
                "merge" => &mut merge,
                "finalize" => &mut finalize,
                "initArgs" => {
                    init_args = Some(expr::parse(&x)?);
                    continue;
                }
                "accumulateArgs" => {
                    args = Some(expr::parse(&x)?);
                    continue;
                }
                "lang" => {
                    match x.as_str() {
                        None => return err(4544704, format!("$accumulator lang must be a string; found: {}", type_name(x.t))),
                        Some("js") => {}
                        _ => return err(4544705, "$accumulator only supports lang: 'js'"),
                    }
                    continue;
                }
                _ => return err(4544706, format!("$accumulator got an unexpected field: {k}")),
            };
            let v = match x.t {
                CODE => V::new(CODE, x.v),
                _ => constant(&x).or_else(|e| if e.code == 0 { err(4544701, format!("$accumulator '{k}' must be a constant expression")) } else { Err(e) })?,
            };
            let Some(s) = source(&v.el()) else { return err(4544702, format!("$accumulator '{k}' must be a String or Code")) };
            *to = Some(Func::new(&s)).filter(|_| !s.is_empty() || k == "finalize");
        }
        let need = |code: i32, k: &str| Err { code, msg: format!("$accumulator missing required argument '{k}'"), extra: vec![] };
        let init = init.ok_or_else(|| need(4544707, "init"))?;
        let accumulate = accumulate.ok_or_else(|| need(4544708, "accumulate"))?;
        // groups are never split here, so there is nothing to merge
        merge.ok_or_else(|| need(4544709, "merge"))?.ok();
        let args = args.ok_or_else(|| need(4544710, "accumulateArgs"))?;
        Ok(Call::Acc { init, init_args: init_args.unwrap_or(Ex::Arr(vec![])), accumulate, args, finalize })
    }
    pub fn args(&self) -> [Option<&Ex>; 2] {
        match self {
            Call::Function(_, a) => [Some(a), None],
            Call::Acc { init_args, args, .. } => [Some(args), Some(init_args)],
        }
    }
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            Call::Function(_, a) => a.bind(vars),
            Call::Acc { init_args, args, .. } => {
                init_args.bind(vars);
                args.bind(vars);
            }
        }
    }
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        self.args()[0].is_none_or(|a| a.deps(out))
    }
    /// Calls the function; for an accumulator, computes what one document gives it.
    pub fn eval(&self, c: &Ctx) -> Res<V<'static>> {
        self.value(c).inspect_err(failed)
    }
    fn value(&self, c: &Ctx) -> Res<V<'static>> {
        match self {
            Call::Function(f, a) => {
                let a = a.eval(c)?;
                if a.t != ARRAY {
                    return err(31266, "The args field must be of type array");
                }
                let args: Vec<El> = iter(&a.b).collect();
                f.as_ref().map_err(Err::clone)?.call(None, &args)
            }
            Call::Acc { args, .. } => {
                let a = args.eval(c)?;
                if a.t != ARRAY {
                    return err(4544712, format!("$accumulator accumulateArgs must evaluate to an array: {}", show::json(&a.el())));
                }
                Ok(a.owned())
            }
        }
    }
    /// The state of a new group.
    pub fn start(&self, key: &V) -> State {
        State { key: V0(if key.t == DOC { key.clone().owned() } else { V::new(DOC, EMPTY) }), ..Default::default() }
    }
    /// Takes in one document's arguments. Gives how much more memory that holds.
    pub fn add(&self, s: &mut State, v: V) -> Res<isize> {
        let old = s.size as isize;
        s.size += v.b.len() + 64;
        s.waiting.push(v.owned());
        if s.waiting.len() >= BATCH || s.waiting.iter().map(|v| v.b.len()).sum::<usize>() > BATCH_BYTES {
            self.work(s).inspect_err(failed)?;
            s.size = s.now.as_ref().map_or(0, |v| v.b.len() + 64);
        }
        Ok(s.size as isize - old)
    }
    fn work(&self, s: &mut State) -> Res<()> {
        let Call::Acc { init, init_args, accumulate, .. } = self else { return Ok(()) };
        if s.now.is_none() {
            let a = init_args.run(&s.key.0.b)?;
            if a.t != ARRAY {
                return err(4544711, format!("$accumulator initArgs must evaluate to an array: {}", show::json(&a.el())));
            }
            s.now = Some(init.as_ref().map_err(Err::clone)?.call(None, &iter(&a.b).collect::<Vec<_>>())?);
        }
        let Ok(f) = accumulate else {
            // it is a part of a script of MongoDB's
            return err(JS_INTERPRETER_FAILURE, "Failed to invoke JS function :: function id = 2: e-runtime message : '__accumulate is not a function', file : 'wasm:function', line : 1, column : 185\n@wasm:function:1:185\n");
        };
        let v = f.fold(&s.now.as_ref().unwrap().el(), &std::mem::take(&mut s.waiting))?;
        work::room(v.b.len())?;
        s.now = Some(v);
        Ok(())
    }
    /// A group's result.
    pub fn finish(&self, s: &mut State) -> Res<V<'static>> {
        self.work(s).inspect_err(failed)?;
        let v = s.now.take().unwrap_or(V::null());
        match self {
            Call::Acc { finalize: Some(f), .. } => f.as_ref().map_err(Err::clone).inspect_err(failed)?.call(None, &[v.el()]),
            _ => Ok(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an $accumulator takes where MongoDB wants a constant: a value, but nothing read from the documents.
    #[test]
    fn constants() {
        let text = |s: &str| doc_of("v", STR, &V::str(s).b);
        let value = |d: &[u8]| constant(&iter(d).next().unwrap()).map(|v| (v.t, v.b.to_vec()));
        assert_eq!(value(&text("function(){}")).unwrap(), (STR, V::str("function(){}").b.to_vec()));
        for reads in ["$a", "$$ROOT", "$$ROOT.a"] {
            assert_eq!(value(&text(reads)).unwrap_err().code, 0, "{reads}");
        }
    }
}
