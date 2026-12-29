//! Cluster parameters.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::base::own::own;
use super::{LIMIT, PARAMETERS, set_use};
use super::system::keep;

// Cluster parameters

/// Each parameter: its name, then its fields with their kind (b true or false, i and l numbers of 32 and 64 bits, d a fraction),
/// what they are at first, and the least they may be. Only defaultMaxTimeMS has an effect here.
pub(super) const CLUSTER_TABLE: &str = "addOrRemoveShardInProgress inProgress:b:false
changeStreamOptions preAndPostImages:x:off
changeStreams expireAfterSeconds:l:3600:1
configServerReadPreferenceForCatalogQueries mustAlwaysUseNearest:b:false
ddlLockOptimisticRecoveryWaitTimeout timeInMs:i:100:0
defaultMaxTimeMS readOperations:l:0:0
fleAllowTotalTagOverheadToExceedBSONLimit shouldOverride:b:false
fleCompactionOptions maxCompactionSize:i:268435456:1 maxAnchorCompactionSize:i:268435456:1 maxESCEntriesPerCompactionDelete:i:350000:1
fleDisableSubstringPreviewParameterLimits shouldOverride:b:false
internalQueryCutoffForSampleFromRandomCursor sampleCutoff:d:0.05:0
internalSearchOptions oversubscriptionFactor:d:1.064:1 batchSizeGrowthFactor:d:1.5:1
internalVectorSearchStoredSource enabled:b:true
onlyTargetDataOwningShardsForMultiWrites enabled:b:false
pauseMigrationsDuringMultiUpdates enabled:b:false
placementHistoryInitializationInProgress inProgress:b:false
shardedClusterCardinalityForDirectConns hasTwoOrMoreShards:b:false";

/// A parameter's fields as given in `d`, or as they are at first.
/// None: what it is before anyone set it.
pub(super) fn cluster_value(line: &str, d: Option<&[u8]>) -> Res<Vec<u8>> {
    let (new, d) = (d.is_some(), d.unwrap_or(EMPTY));
    let mut parts = line.split(' ');
    let name = parts.next().unwrap();
    let fields: Vec<Vec<&str>> = parts.map(|f| f.split(':').collect()).collect();
    let inside = |code: i32, m: String| match name {
        "changeStreamOptions" => bad(format!("Failed parsing new changeStreamOptions valueBSON field 'changeStreamOptions.{m}")),
        _ => err(code, format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field 'ClusterServerParameter.{m}")),
    };
    // what is missing there comes before what is unknown
    let unnamed = name == "changeStreamOptions" && get(d, b"preAndPostImages").is_none();
    if !unnamed && let Some(e) = iter(d).find(|e| !matches!(e.key, b"_id" | b"clusterParameterTime") && !fields.iter().any(|f| f[0].as_bytes() == e.key)) {
        return inside(40415, format!("{}' is an unknown field.", String::from_utf8_lossy(e.key)));
    }
    let mut o = vec![];
    let at = o.begin();
    for f in fields {
        let k = f[0];
        // null stands for the usual value
        let given = get(d, k.as_bytes()).filter(|e| f[1] == "x" || !e.is_nullish());
        let wrong = |e: &El, want: &str| inside(TYPE, format!("{k}' is the wrong type '{}', expected type{want}", type_name(e.t)));
        match f[1] {
            "x" => {
                if !new {
                    let x = o.begin_el(DOC, k.as_bytes());
                    o.str("expireAfterSeconds", f[2]);
                    o.end(x);
                    continue;
                }
                let Some(p) = given else { return inside(0, format!("{k}' is missing but a required field")) };
                if !matches!(p.t, DOC | ARRAY) {
                    return bad(format!("Failed parsing new changeStreamOptions valueinvalid parameter: expected an object ({k})"));
                }
                let Some(e) = get(p.v, b"expireAfterSeconds").map(V::of) else { return inside(0, "expireAfterSeconds' is missing but a required field".into()) };
                let x = o.begin_el(DOC, k.as_bytes());
                match e.el().is_num().then(|| e.el().whole()) {
                    Some(n) if n > 0 => o.i64("expireAfterSeconds", n),
                    Some(_) => return bad("Numeric value of 'expireAfterSeconds' should be positive"),
                    None if e.el().as_str() == Some("off") => o.str("expireAfterSeconds", "off"),
                    None => return bad("Non-numeric value of 'expireAfterSeconds' should be 'off'"),
                }
                o.end(x);
            }
            "b" => match given {
                Some(e) if e.t != BOOL => return wrong(&e, " 'bool'"),
                e => o.bool(k, e.map_or(f[2] == "true", |e| e.truthy())),
            },
            kind => {
                let v = match given {
                    Some(e) if !e.is_num() => return wrong(&e, &format!("s {}", if name == "changeStreams" { "'[long, double, decimal, int]'" } else { "'[decimal, int, long, double]'" })),
                    Some(e) => e.as_f64(),
                    None => f[2].parse().unwrap(),
                };
                if name == "changeStreams" && v < 1.0 {
                    return bad(format!("Expected a positive integer for '{k}' field"));
                }
                if v < f[3].parse().unwrap() {
                    return bad(format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field '{k}' value must be >= {}, actual value '{v}'", f[3]));
                }
                match kind {
                    "i" => o.i32(k, v as i32),
                    "l" => o.i64(k, v as i64),
                    _ => o.f64(k, v),
                }
            }
        }
    }
    o.end(at);
    Ok(o)
}
pub(super) fn put_parameter(name: &'static str, v: Vec<u8>) {
    if name == "defaultMaxTimeMS" {
        set_use(LIMIT, opt_int(&v, "readOperations", 0) > 0);
    }
    own().state.cluster.write().unwrap().insert(name, v);
}
/// The table's line for a parameter.
fn parameter(name: &str) -> Res<&'static str> {
    CLUSTER_TABLE.lines().find(|l| l.split(' ').next() == Some(name)).map_or_else(|| err(NO_SUCH_KEY, format!("Unknown server parameter: {name}")), Ok)
}
pub(super) fn get_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let wrong = |t: u8| err(TYPE, format!("BSON field 'getClusterParameter.getClusterParameter' is the wrong type '{}', expected types '[string]'", type_name(t)));
    let mut lines = vec![];
    match cx.arg.t {
        STR if cx.arg.as_str() == Some("*") => lines.extend(CLUSTER_TABLE.lines()),
        STR => lines.push(parameter(cx.arg.as_str().unwrap_or(""))?),
        ARRAY => {
            for e in cx.arg.items() {
                let Some(n) = e.as_str() else { return wrong(e.t) };
                lines.push(parameter(n)?);
            }
            if lines.is_empty() {
                return bad("Must supply at least one cluster server parameter name to getClusterParameter");
            }
        }
        t => return wrong(t),
    }
    let set = own().state.cluster.read().unwrap();
    let a = o.begin_el(ARRAY, b"clusterParameters");
    for (i, l) in lines.into_iter().enumerate() {
        let name = l.split(' ').next().unwrap();
        let d = o.begin_el(DOC, &idx(i));
        match set.get(name) {
            Some(v) => iter(v).for_each(|e| o.el(&e)),
            None => {
                o.str("_id", name);
                if cx.srv.repl.is_some() {
                    o.raw(TS, b"clusterParameterTime", &[0; 8]);
                }
                iter(&cluster_value(l, None)?).for_each(|e| o.el(&e));
            }
        }
        o.end(d);
    }
    o.end(a);
    Ok(())
}
pub(super) fn set_parameter(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "o!")])?;
    let mut it = cx.arg.items();
    let Some(e) = it.next() else { return err(NO_SUCH_KEY, "No cluster parameter provided") };
    if it.next().is_some() {
        return err(INVALID_OPTIONS, "setClusterParameter only supports setting exactly one parameter");
    }
    let line = parameter(crate::types::bson::key_str(e.key)?)?;
    if e.t != DOC {
        return bad("Cluster parameter value must be an object");
    }
    if let Some(k) = e.items().find(|k| k.key.first() == Some(&b'$')) {
        let k = String::from_utf8_lossy(k.key);
        return err(DOLLAR_PREFIXED_FIELD_NAME, format!("The dollar ($) prefixed field '{k}' in '{k}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith."));
    }
    let name = line.split(' ').next().unwrap();
    if get(e.v, b"clusterParameterTime").is_some() {
        return err(IDL_DUPLICATE_FIELD, format!("Failed parsing ClusterServerParameter '{name}' :: caused by :: BSON field 'ClusterServerParameter.clusterParameterTime' is a duplicate field"));
    }
    if get(e.v, b"_id").is_some() {
        return bad("Can't have multiple _id fields in one document");
    }
    let v = cluster_value(line, Some(e.v))?;
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", name);
    o.raw(TS, b"clusterParameterTime", &crate::language::expr::stamp());
    iter(&v).for_each(|e| o.el(&e));
    o.end(d);
    let _one = own().state.change.lock().unwrap();
    keep(&cx.srv.db, PARAMETERS, name, Some(&o))?;
    put_parameter(name, o);
    Ok(())
}
