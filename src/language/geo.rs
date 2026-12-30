//! Shapes on the sphere and in the plane: reading them from documents, what lies in what, how far apart things are, and
//! cells that an index can hold. The sphere's arithmetic follows Google's S2 geometry library (Apache 2.0) operation by
//! operation, as MongoDB uses it, because answers at borders depend on every rounding.
mod cells;
mod near;
mod polygon;
mod read;
mod shape;
mod sphere;
#[cfg(test)]
mod tests;
pub use cells::{Grid, cell, cells, cover};
pub use near::{Near, reach};
pub use read::{indexed, query, stored};
pub use shape::Shape;

/// The earth's radius in metres, as MongoDB has it.
pub const EARTH: f64 = 6378100.0;
pub type P2 = [f64; 2];
pub type P3 = [f64; 3];
