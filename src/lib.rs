//! Sekkei — canonical `OpenAPI` 3.0 serde types, multi-format loading, and ref resolution.

pub mod error;
pub mod load;
pub mod overlay;
pub mod types;
pub mod visitor;

#[cfg(test)]
pub(crate) mod test_fixtures;

pub use error::*;
pub use load::*;
pub use overlay::{OverlayError, apply_overlay, load_spec_with_overlay};
pub use types::*;
pub use visitor::*;

#[cfg(any(test, feature = "test-support"))]
pub use load::MockSpecLoader;
