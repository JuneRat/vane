//! HTTP adapters implementing the shared cloud ports.
pub mod open115;
pub use open115::Open115Driver;
pub use vane_cloud::driver::*;
pub use vane_cloud::traffic;
