#[cfg(feature = "c")]
#[allow(clippy::missing_safety_doc)] // kalkidb.h says what the callers must see to
pub mod c;
#[cfg(feature = "embed")]
pub mod embed;
#[cfg(feature = "embed")]
mod fork;
