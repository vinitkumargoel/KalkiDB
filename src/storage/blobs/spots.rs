//! Where the pieces of a blob are. Most files are small and have one piece, which needs no memory besides the entry itself: a million
//! small files cost about 100 MB less than with a list for each.
use super::Spot;
use std::ops::Deref;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) enum Spots {
    One(Spot),
    Many(Arc<[Spot]>),
}
impl Deref for Spots {
    type Target = [Spot];
    fn deref(&self) -> &[Spot] {
        match self {
            Spots::One(s) => std::slice::from_ref(s),
            Spots::Many(s) => s,
        }
    }
}
impl From<Vec<Spot>> for Spots {
    fn from(v: Vec<Spot>) -> Spots {
        if let [one] = v[..] { Spots::One(one) } else { Spots::Many(v.into()) }
    }
}
