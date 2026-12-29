//! $sample: some documents by chance.
use crate::base::err::*;
use crate::types::bson::*;
use crate::pipeline::stage::Stage;

pub(in crate::pipeline) fn sample(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(28745, "the $sample stage specification must be an object");
    }
    let mut size = None;
    for x in iter(e.v) {
        match key_str(x.key)? {
            "size" if !x.is_num() => return err(28746, "size argument to $sample must be a number"),
            // fractions are cut off and what does not fit is the largest number
            "size" => size = Some(x.whole()),
            k => return err(28748, format!("unrecognized option to $sample: {k}")),
        }
    }
    match size {
        None => err(28749, "$sample stage must specify a size"),
        Some(n) if n > 0 => Ok(Stage::Sample(n as usize)),
        _ => err(28747, "size argument to $sample must be a positive integer"),
    }
}
